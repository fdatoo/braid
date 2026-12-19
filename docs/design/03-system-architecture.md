# System architecture

Braid ships as one binary, `braid`, with three roles: `braid serve` (the forge), `braid runner` (executes pipelines, queue runs and hosted sessions) and the client CLI (`braid co`, `braid merge`, `braid queue`, `braid stack`, `braid session`, `braid issue`, `braid repo`, `braid auth`). A small install runs `serve` with an in-process runner. Larger installs add runners on other machines (D1).

*Diagram: Every write passes one authorization point, one pure core and one transaction (architecture · clients, layers inside braid serve, ports, runner)*

Requests enter at the edges, are authorized once, and reach a pure core through the shell. Only the ports touch the outside world, which is what lets the simulator replace them.

## Processes

| Process | Listens on | Holds | Notes |
| --- | --- | --- | --- |
| `braid serve` | HTTP `:7420` (API, web app, git smart HTTP, LFS, events), SSH `:2222` (git only) | The database, the blob store, the instance key | Terminates TLS itself or sits behind a reverse proxy. Trusts no proxy header unless configured (WH-10). |
| `braid runner` | Nothing. Dials the server. | A runner credential, a local snapshot cache | Holds no forge secrets and no deploy secrets (CI-2). Linux only for hosted work. |
| Sandbox | Nothing | One job or session | gVisor by default. Lives exactly as long as its lease. |
| `git fsck` | Nothing | One quarantined pack | The only subprocess `serve` starts. No user string in its arguments. |

## Layers

The code is split so that everything with a decision in it is pure and everything with I/O in it is thin.

1. **Cores.** Sync, deterministic Rust with no I/O: `refs`, `pulls`, `queue`, `stacks`, `sched` (runner leases), `sessions`, `issues`, `notify`, `authz`. Each exposes `step(&mut State, Event) -> Vec<Effect>` or pure query functions. Cores never read a clock. Time arrives as an event.
2. **Ports.** Traits for everything outside the process: `Db` (domain operations), `BlobStore`, `Clock`, `Rng`, `Outbound` (the filtered HTTP client), `Mailer`, `Sandbox`, `ObjectCheck` (fsck), `Keyring`.
3. **Shell.** Async services that load state through `Db`, call a core, persist the new state and its effects in one transaction, then run the effects. The shell is written against `braid-rt` (spawn, sleep, channels, sockets, files), never against tokio directly (D2).
4. **Edges.** HTTP routes, the SSH server, the git protocol servers and the runner protocol. Edges parse input into typed requests, call `authz`, and hand off to the shell.

`braid-rt` has two implementations. `rt-tokio` is production. `rt-sim` is a single-threaded executor that schedules tasks from a seed, owns virtual time, and provides fake sockets and files with fault injection. A lint (`clippy::disallowed_methods` and `disallowed_types`) bans `std::time`, `std::fs`, `std::net`, `tokio::*`, `rand::thread_rng` and `reqwest`-style clients outside the two runtime crates and `braid-net`.

## Workspace layout

```
crates/
  braid-types/       ids, OIDs, ref names, typed newtypes, error taxonomy
  braid-authz/       actions, roles, scopes, the decision table
  braid-refs/        ref log core
  braid-git/         pack ingest, pack generation, object access, diff, merge, blame
  braid-proto/       git wire protocols: receive-pack, upload-pack v2, LFS batch
  braid-pulls/       pull requests, reviews, landing rules and evidence, mergeability
  braid-stacks/      stack model and restack planning
  braid-queue/       merge queue core (mirrors spec/Queue.tla)
  braid-sched/       runner leases and job scheduling
  braid-pipeline/    pipeline.toml model, DAG expansion, trust tiers
  braid-sessions/    session record, permission requests, agent capability model
  braid-issues/      issues, cycles, views, automation rules
  braid-notify/      inbox, subscriptions, delivery planning
  braid-policy/      .braid/*.toml schemas, validation, effective policy
  braid-search/      trigram index, query planner
  braid-render/      markdown to AST, syntax tokens
  braid-db/          the Db trait and conformance suite
  braid-db-mem/      in-memory backend (simulator)
  braid-db-sqlite/   SQLite backend
  braid-blob/        BlobStore trait, filesystem backend, (later) S3
  braid-net/         Outbound client, address policy
  braid-rt/          runtime trait; rt-tokio/ and rt-sim/
  braid-api/         route table, handlers, OpenAPI generation
  braid-ssh/         embedded SSH server
  braid-runner/      runner agent, sandbox drivers, snapshot cache
  braid-agent/       ACP client, attached-agent endpoint
  braid-cli/         the client commands
  braid-server/      wiring for `braid serve`
  braid-sim/         whole-system simulator and workload generators
spec/                TLA+ specs and broken variants
web/                 the Solid app
ledger/              ledger rows as data, mapped to test IDs
```

## Request and event flow

A write follows the same five steps everywhere: authenticate, authorize through `authz::decide`, do slow work outside any transaction (receive a pack, compute a diff), run one short transaction that calls a core and persists state plus an outbox of effects, then deliver effects from the outbox (events to browsers, jobs to the scheduler, webhooks, notifications). Subscribers are fed from committed outbox rows, never from the request that caused them, so a crash between commit and delivery loses nothing and a crash before commit shows nothing.

The outbox gives every committed change an instance-wide sequence number. That number is the cursor for browser event streams, webhooks, the search indexer and the CLI’s `--wait` flags.
