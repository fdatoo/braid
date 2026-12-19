# Fixed decisions and invariants

These were decided before this doc and are treated as constraints. Decisions made in this doc are numbered D1 to D40 and listed with reasons in the last section.

| Area | Fixed decision |
| --- | --- |
| Language | The backend is Rust. |
| Refs | Braid’s per-ref compare-and-swap log is the source of truth. Reftable is an export. |
| Database | SQLite first (WAL, one writer, `BEGIN IMMEDIATE`), behind an adapter defined by domain operations, with a shared conformance suite and an in-memory backend for the simulator. Postgres later. |
| Blobs | One content-addressed blob adapter for packs, LFS, artifacts and caches. Filesystem first, S3 second. |
| LFS | Access per (repo, OID), tokens name the real principal, locks are repo-scoped, GC by reachability with a grace period. |
| Push | Braid’s own receive-pack on gitoxide crates, packs indexed in-process, `git fsck` as the only subprocess until gix-fsck matches it in a differential test. |
| Verification | Deterministic simulation, property tests, TLA+ for the merge queue, differential tests against stock git. Scalability gets equal weight. |
| Audience | Self-hosting is the primary audience. |
| Product | The forge owns the merge queue, pull request state and stacks natively. Sessions are two-way and multi-agent. Settings live as files in `.braid/`. |
| Front end | Solid 2, Vite, ui-sdk, `braid.css` tokens, Atkinson Hyperlegible Next and Mono. |

## How Braid holds the ledger’s 15 invariants

Each invariant is enforced by one mechanism in one place, and asserted at runtime where the ledger asks for it.

| # | Invariant | Mechanism | Section |
| --- | --- | --- | --- |
| 1 | A protected branch only fast-forwards to the exact tree that was tested | `RefStore::commit` refuses a queue merge unless the new commit is the recorded candidate, its tree hash equals the tested tree hash, and the old tip is its ancestor. The check runs inside the ref transaction. | Merge queue |
| 2 | Authorization binds to a SHA | Landing evidence, run approvals and push approvals are rows keyed on commit and diff identity, base branch and policy version. Any change to a key voids the row. | Pull requests |
| 3 | Merge decisions read live state | One `mergeable(change, now)` predicate, evaluated at enqueue and again inside the merge transaction. The queue core stores no cached verdicts. | Merge queue |
| 4 | Isolation is an allowlist built by the runner | The sandbox spec is a closed Rust struct the runner fills in. Job definitions can only choose among values the policy allows. | CI |
| 5 | Credentials die with the job and never touch the workspace | Job tokens are leases checked on every use against the live job. Git access inside a sandbox goes through a credential helper socket, never a file. | CI |
| 6 | Permissions come from one function, default deny | `authz::decide(actor, action, resource)` backed by one exhaustive table. Every route and every git or LFS verb declares its action at compile time. | Identity |
| 7 | User input never reaches a control channel | No git subprocess takes user strings (the one subprocess reads a pack from a path Braid chose). Internal messages are typed structs. Forge edits act on git objects, never a working tree. | Git layer |
| 8 | Writes to different refs never wait on each other | Compare-and-swap per ref, no repo-wide lock, slow work done before the transaction. | Git layer |
| 9 | Ref cost is flat in the number of refs | Refs are indexed rows. Create and delete are single-row writes plus a log append. | Git layer |
| 10 | Performance budgets are tests | LOAD suite with fixed budgets, run on a constrained profile on every change. | Scalability |
| 11 | Objects are loaded through their parent | Loader functions take `(repo, id)`. A by-ID loader does not exist in the adapter trait. | Database |
| 12 | Access is computed at read time | No stored permission decisions. Derived tokens are re-checked on use. Aggregate views filter per item. | Identity |
| 13 | One outbound client, public addresses only, pinned | `braid-net::Outbound` is the only type that can open a client socket. It resolves, checks and connects to the same IP. | API and integrations |
| 14 | Any version upgrades straight to the latest, or leaves the old one running | Snapshot before migrate, migrations with preconditions, fixture databases from every release in CI. | Operations |
| 15 | Anonymous and derived work is bounded | Private by default, quotas enforced on write for every cache, deadlines on every query, rebuildable indexes. | Scalability |

Every ledger row ID (MQ-1, CI-9, RP-5 and so on) becomes at least one test tagged with that ID. A CI check fails if a row has neither a test nor a written waiver. The only waivers at 1.0 are rows for features Braid does not ship (WA-8, SAML).
