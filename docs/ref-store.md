# Braid ref store and fetch serving

Dec 18, 2026 · @Fynn Datoo

## Recommendation

Braid should own its refs as a per-ref compare-and-swap log, stored in the same transactional store as the rest of the forge state. Git objects should live in immutable, content-addressed packs, and git’s reftable format should be an export used for compatibility and differential testing, not the source of truth. This is the shape GitHub moved to in 2026 for agent-scale traffic, reduced to a single node.

For reads, Braid should avoid clones where it can. Braid runs its own CI runners, so a job can mount a read-only snapshot of the tree from the object store instead of cloning over the network. Real fetches should be served from multi-pack bitmaps, geometric repacking and a pack cache, which together cut fetch CPU by 35% to 9x at GitHub, GitLab and Datadog.

Why now: this is the decision most expensive to change later, and it is where three ledger invariants meet: atomic multi-ref updates (RP-2), writes to different refs never waiting on each other (SC-1), and flat cost per ref (SC-7). A ref log that is a pure state machine also drops straight into the deterministic simulator.

## Decisions

All decided by Fynn on 2026-12-17.

| Area | Decision | Why |
| --- | --- | --- |
| Language | The backend is written in Rust. | Fynn’s call. |
| Ref store | Braid’s per-ref log is the source of truth. Reftable is an export for compatibility and DIFF tests. | Meets RP-1, RP-2, RP-4, SC-1 and SC-7, and runs inside the simulator. |
| Database | SQLite first (WAL mode, one writer, `BEGIN IMMEDIATE`), behind an adapter defined by domain operations. Postgres comes later, when multi-node is needed. | Self-hosting is the primary audience. GitLab dropped MySQL because a SQL-level abstraction forced a lowest common denominator. |
| Database adapter contract | Every backend passes the same PBT and DST conformance suite, and an in-memory backend serves the simulator. | Keeps a second backend cheap and honest. |
| Blob and LFS storage | One content-addressed blob adapter for packs, LFS, artifacts and caches. The filesystem backend comes first and an S3 backend second. | One less service for self-hosters, and MinIO CE is in maintenance mode. |
| LFS access | Access is checked per (repo, OID). Tokens name the real principal, lock operations are repo-scoped, and GC works by reachability with a grace period. | Gitea CVE-2026-28740, CVE-2026-58435 and CVE-2026-20897. |
| Push protocol | Braid implements the server side of receive-pack in Rust on gitoxide’s lower-level crates. It indexes packs in-process with gitoxide and gates objects with `git fsck` (hosting checks) as the only subprocess. | Neither gitoxide nor libgit2 has a server side. gix-fsck lacks hash validation and git’s hosting checks. libgit2 would parse hostile packs in C. |
| Dropping `git fsck` | Allowed once gix-fsck rejects the same bad-object corpus in a DIFF test. Until then, run both and alert on any disagreement. | Turns the gap into a source of gitoxide bug reports. |

## Options compared

The `files` backend fails most of the ledger. Reftable fixes atomicity and ref cost, but it still serializes every write in a repo through one lock. Only Braid’s own log meets all of the invariants. The price is more code, and that code needs differential testing against git to stay compatible.

| Invariant (ledger row) | git `files` backend | git reftable | Braid per-ref log |
| --- | --- | --- | --- |
| Multi-ref updates are all or nothing (RP-2) | No. Refs update one at a time, so a crash can leave some moved and others not ([Gitaly design doc](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/gitaly_transaction_management)) | Yes | Yes, one log append per transaction |
| Ref cost is flat in the number of refs (SC-7) | No. A delete rewrites all of `packed-refs`; deletes cost about 20x writes in Gitaly ([reftable rollout](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/gitaly_reftable_rollout)) | Yes. O(1) deletes, with compaction in the background | Yes, given an indexed store |
| Writes to different refs never wait on each other (SC-1) | Partly. Locks are per ref, but `packed-refs` is shared | No. Every write takes the repo-wide `tables.list` lock, and until a 2024 patch a writer failed at once if the lock was held ([git list](https://lore.kernel.ime.usp.br/git/ZuqfufrL_de7Oaq1@pks.im/t/)) | Yes. Compare-and-swap per ref, as in GitHub’s 2026 design ([GitHub](https://github.blog/engineering/inside-githubs-new-git-storage-architecture/)) |
| An interrupted write leaves no blocking lock (RP-1) | No. Stale `.lock` files have blocked Codeberg repos for days | Partly. One lock file instead of many | Yes. No lock files; the store’s transactions roll back |
| Names unique after case folding (RP-4) | No. The ref name is a file path | No by itself; needs a check | Yes. Enforced as a unique index on the folded name |
| Every ref move has an authorized cause | No history beyond the optional reflog | Reflog only | Yes. Each log entry records actor, reason and approval |
| Works with git tools and DIFF tests | Native | Native in Git 2.45 and later, but still documented as experimental ([git docs](https://code.googlesource.com/git/+/3deb97fe24eccb1245e9323475f10cfba705e08f/Documentation/ref-storage-format.adoc)) | Through an export to reftable, checked by DIFF on every change |
| Code Braid must own | None | None | The log, the export, and a receive path that commits refs itself |

GitLab’s move to reftable is a warning about migration cost. Git’s migrate command doesn’t lock the repo, validation means comparing `for-each-ref` before and after, and rolling back is untested. Picking the final format before the first repo exists avoids all of that.

GitLab’s own design for a write-ahead log above git, with one writer per partition and snapshot reads, was marked rejected when its product direction changed ([Gitaly design doc](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/gitaly_transaction_management)). Its problem list still reads as the case for owning the log: non-atomic ref updates, objects migrated from quarantine without dependency checks, reads seeing half-finished writes, and backups capturing states that never existed.

## Fetch serving

Every large forge here hit the same wall: CI clones, not human pushes, exhausted the git servers. Reads outnumber writes 100 to 1,000 times at GitHub, and Braid’s agents and CI jobs will fetch at least as often as they push. Four fixes recur.

| Who | What broke | What fixed it | Result |
| --- | --- | --- | --- |
| [GitLab, 2020–22](https://about.gitlab.com/blog/git-fetch-performance/) | CI fetches of `gitlab-org/gitlab` overloaded Gitaly and caused incidents. A hand-made pre-clone script hid the load and once made builds silently use stale checkouts. | A pack-objects cache inside Gitaly, so identical fetches reuse one generated pack | 20 parallel clones: 27 s to 7.5 s, server CPU 100% to 40%, about 9x less CPU |
| [Datadog](https://datadoghq.com/blog/engineering/gitretriever) | Hundreds of CI jobs fetching a large monorepo at once took several seconds of server CPU each and caused multi-hour outages. More capacity and CDNs didn’t fix it. | Read relays fed by mirrors, a pack cache, and a small read API (file at commit, merge base) so many jobs don’t need a clone at all | Traffic grew about 20x at about 40 ms median; about half of fetches served from cache; backend CPU down 3–4x |
| [GitHub, monorepo maintenance](https://blog.github.com/open-source/git/scaling-monorepo-maintenance/) | Full repacks of big repos hit maintenance timeouts, and bitmaps only worked with a single pack | Multi-pack bitmaps, reverse indexes and geometric repacking | Fetch CPU peaks down about 35%; repack time about 1 min to 15 s |
| [GitLab, bundle-uri](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/bundle_uri) | Pack caches go stale whenever a branch tip moves | Clients download a static bundle from object storage first, then fetch only the delta | No numbers yet; private repos need short-lived signed URLs |

What this means for Braid:

- **Don’t clone for CI.** Braid owns the runners, so a job can mount a read-only snapshot of its commit’s tree from the object store. That removes most fetch traffic. A read-only, content-addressed mount also avoids the cache-poisoning class in the ledger (CI-4, CI-5).
- **Give agents a read API.** Many agent reads are “file at commit”, “diff of these two” or “merge base”. Datadog found a small API removed a large share of clones.
- **Build bitmaps and geometric repacking in from the start.** Both are git features, so the DIFF tests cover them.
- **Cache packs by (want, have) request.** Real `git fetch` from laptops and external tools still needs this.

## Write and read paths

A push becomes visible only when its ref log entry commits, and that entry can only point at objects already stored and checked. This matches the order GitHub uses: upload the pack first, then commit the refs.

**Push**

1. Receive the pack into a quarantine area with a memory cap and a size limit that fails fast with a message (SC-4).
2. Run git’s hosting fsck checks on every object, then the forge’s policy checks: approvals bound to SHAs, name rules, scope of the pushing token (RP-8, MQ-10).
3. Write the pack to the immutable object store and make it durable.
4. Commit one ref log transaction: compare-and-swap on each ref touched, with actor and reason recorded. Writes to other refs proceed in parallel (SC-1).
5. Export the change to the repo’s reftable copy and notify subscribers (UI, queue, CI) from the committed log entry, never from the push request.

**Read**

1. CI jobs mount a read-only tree snapshot for their exact commit.
2. Agents use the read API for file, diff and merge-base queries.
3. Everyone else gets a normal `git fetch`, served from bitmaps and a pack cache.
4. “Has this repo changed?” is one comparison against the log’s sequence number (SC-2).

**Background**

- Geometric repacking, triggered by measured pack counts. It must prove the merged pack has the same objects as its inputs before swapping it in (SC-5).
- Ref log compaction and reftable export checks.

## Database and blob storage

Start with SQLite behind a domain-level adapter, and put every large immutable thing (git packs, LFS objects, CI artifacts, caches) behind one content-addressed blob adapter whose first backend is the local filesystem.

**Database: SQLite first, adapter at the domain level**

- **Use SQLite in WAL mode with one writer connection, and start write transactions with `BEGIN IMMEDIATE`.** Gitea’s “database is locked” deadlocks came from two transactions each holding a read lock and both trying to upgrade; `BEGIN IMMEDIATE` made the deadlock stop reproducing where it had hit 70–80% of runs ([Gitea #10368](https://github.com/go-gitea/gitea/issues/10368)).
- **Keep slow work out of write transactions.** The push path already does this: packs are uploaded and checked before the ref transaction, so the transaction is a handful of small writes. One writer then serializes commits for microseconds, not for the length of a push. This is an estimate; the SC-1 load test is what decides whether SQLite holds up.
- **Put the adapter at the level of domain operations, not SQL.** GitLab dropped MySQL in 2019 because supporting two databases meant hacks for JSON columns, 20-byte prefix indexes on binary columns, `if mysql?` branches where CTEs were missing, and a separate analytics implementation that wouldn’t scale. MySQL ran on under 1% of instances ([GitLab #51173](https://gitlab.com/gitlab-org/gitlab-foss/-/issues/51173), [#52442](https://gitlab.com/gitlab-org/gitlab-foss/issues/52442)). An interface like “commit ref transaction” or “enqueue change” lets each backend use its own SQL well, instead of an ORM forcing the common subset.
- **The conformance suite is the adapter’s contract.** The same PBT and DST tests run against every backend. An in-memory backend for the simulator comes almost free.
- **Add Postgres when someone needs more than one node, not before.**
- **Backups stay consistent for free.** Packs are immutable and always durable before any ref points at them, so snapshotting SQLite (its backup API or `VACUUM INTO`) and then copying blobs always yields a restorable pair.

**Blobs and LFS: filesystem first, S3 as the second backend**

- **Default to a plain directory, not a local S3 server.** Bundling an S3 server is one more service for self-hosters to run and upgrade. MinIO, the usual choice, put its community edition into maintenance mode in December 2025 ([InfoQ](https://www.infoq.com/news/2025/12/minio-s3-api-alternatives)). The S3 adapter then covers AWS, R2 and self-hosted Garage (AGPLv3), SeaweedFS or RustFS (Apache 2.0) for people who want them.
- **Knowing an object’s hash is not permission to read it.** Gitea let a user link a private repo’s LFS object into their own repo by its OID, because the check was “is this object accessible somewhere” rather than “does the caller have code access to a repo that owns it” ([CVE-2026-28740](https://advisories.gitlab.com/golang/gitea.dev/CVE-2026-28740/)). Deduplicate storage by hash, but check access by (repo, OID).
- **LFS tokens name the real principal.** Gitea’s LFS tokens for deploy keys carried the repo owner’s user ID, so one deploy key could read every private LFS object its owner could ([CVE-2026-58435](https://advisories.gitlab.com/golang/code.gitea.io/gitea/CVE-2026-58435/)).
- **Every LFS lock operation is scoped to its repo.** Gitea let a writer on one repo delete LFS locks on another ([CVE-2026-20897](https://bugzilla.redhat.com/show_bug.cgi?id=2432204)).
- **Garbage collection goes by reachability from the ref log, with a grace period.** Gitea users found orphaned LFS files that no cron task removed, and suspected one task had deleted live files ([Gitea forum](https://forum.gitea.com/t/garbage-collection-for-lfs-files/8497)). Mark-and-sweep against the ref log, tested in DST with concurrent pushes, settles both.
- **Presigned URLs for private content are short-lived and scoped to one object.** GitLab’s bundle-uri design called this out for private repos.

## Tests this design adds

- **DIFF, every change:** replay random ref transactions through Braid and through stock git with reftable; the exported refs must match byte for byte.
- **DST:** crash between pack upload and ref commit; there must be no dangling ref, and the orphaned pack is collected later.
- **LOAD:** 1,000 simulated agents pushing to separate branches of one repo; throughput must grow with writers, and p99 must stay within budget at 1M refs.
- **LOAD:** 100 CI jobs starting at once on the same commit; server CPU stays under budget because no job clones.
- **PBT:** the ref log is a pure function of (state, event), so queue traces from the TLA+ spec replay against it directly.

## Open questions

- Does a single SQLite writer meet the SC-1 load budget for 1,000 agents? If not, which writes move to a second database file first?
- Reftable export needs stock git until gitoxide can write reftable. Is a subprocess acceptable there, or should export run off the push path in the background?
- How long do tree snapshots for CI stay mounted, and how are they garbage collected?

## Sources

Read on 2026-12-18. Links sit beside each claim above. Main sources: [GitHub’s new Git storage architecture](https://github.blog/engineering/inside-githubs-new-git-storage-architecture/), [GitHub: bridge to agent-scale Git](https://blog.github.com/engineering/the-bridge-to-agent-scale-git-infrastructure/), [GitHub: scaling monorepo maintenance](https://blog.github.com/open-source/git/scaling-monorepo-maintenance/), [Gitaly reftable rollout](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/gitaly_reftable_rollout), [Gitaly transaction management](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/gitaly_transaction_management), [reftable lock timeout patches](https://lore.kernel.ime.usp.br/git/ZuqfufrL_de7Oaq1@pks.im/t/), [GitLab fetch performance](https://about.gitlab.com/blog/git-fetch-performance/), [GitLab bundle-uri](https://handbook.gitlab.com/handbook/engineering/architecture/design-documents/bundle_uri), [Datadog gitretriever](https://datadoghq.com/blog/engineering/gitretriever).
