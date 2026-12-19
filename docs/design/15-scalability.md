# Scalability

One person running many agents is a high-write workload, so Braid is sized for 1,000 agents pushing to one repository and 100 pipeline jobs starting at once, on one node. Every number below is a budget enforced by a LOAD test.

## Workload model

| Dimension | Design point |
| --- | --- |
| Concurrent agents pushing to one repository, each to its own branch | 1,000 |
| Refs in one repository | 1,000,000 |
| Read to write ratio | 100 to 1 or higher |
| Pipeline jobs starting on one commit at once | 100 |
| Changes waiting in one lane | 1,000 |
| Issues and pull requests in one repository | 100,000 each |
| Open browser event streams | 1,000 |
| Files in one pull request | 3,000 |

## Hardware profiles

| Profile | Machine | Used for |
| --- | --- | --- |
| Constrained | 1 vCPU, 512 MB RAM, slow disk | The floor for `braid serve` without a local runner. Every change runs the LOAD suite here (SC-8). |
| Reference | 4 vCPU, 8 GB RAM, NVMe | The design point above. Nightly. |

Supported platforms are Linux on x86-64 and arm64 for everything, and macOS for `braid serve` without hosted sandboxes (D30).

## Budgets

These are the starting budgets. The first milestone measures them on real hardware. After that a budget may be tightened by a normal change, and loosened only by a change that states why.

| Path | Budget on the reference profile | Ledger |
| --- | --- | --- |
| Empty push, server time, p99 | 50 ms (150 ms on constrained) | SC-3 |
| Ref transactions per second, disjoint refs, 1,000 writers | 1,000 sustained, p99 commit wait 50 ms | SC-1 |
| Branch create and delete latency at 1,000,000 refs versus 1,000 refs | Within 1.5x | SC-7, RP-2 |
| “Has this repository changed” | One indexed read, under 1 ms | SC-2 |
| Push of 10,000 commits and 100,000 files | Completes under a 256 MB memory cap | SC-4 |
| 100 jobs starting on one commit | Zero pack generations. Manifest served from cache. | Fetch serving |
| Identical fetches, 20 in parallel | One pack generation | Fetch serving |
| Queue core step at 1,000 queued changes | 5 ms | SC-6 |
| First screen of a 3,000-file diff, server time, p95 | 500 ms | RS-5 |
| Issue or pull request list page (50 rows) at 100,000 rows, p95 | 50 ms |  |
| Code search on 1 GB of unique blobs, p95 | 200 ms, hard deadline 2 s | SE-1 |
| Creating 1,000 branches of the same tree | No new index work | SE-4 |
| Password plus TOTP, single active flow, production hashing, p95 | 1 s on constrained, 500 ms on reference, excluding enrollment and think time; sample counts recorded, concurrency measured separately (D49) |  |
| Event delivery to 1,000 streams, p99 | 250 ms on both profiles (D49) |  |
| Crawler walking every commit URL of a large repository | Signed-in p95 latency unchanged within 20% | OP-1 |
| Each schema migration on a large generated instance | Stated estimate, and within it | UP-4 |

## Where the design gets its scale

- **Writes are short.** Packs are received, indexed and checked before any transaction. A ref transaction is a few row writes, and group commit shares one fsync among many. Writers to different refs only share the commit, never a lock.
- **Most reads are not git reads.** Runners mount snapshots, agents use the read API, and browsers read cached, paged, structured results. Upload-pack serves laptops and outside tools.
- **Derived data is keyed by content.** Diffs by tree pair, highlights and search postings by blob hash, blame by commit and path, pack cache by request. Agents creating many branches of nearly identical trees add almost no derived work.
- **Everything derived is bounded.** Each cache has a quota enforced on write with eviction, and the forge keeps serving when a cache is full or its cleaner is stopped (OP-2).
- **Anonymous work is bounded.** Anonymous access is off by default. When it is on, expensive views (old commits, blame, diffs, archives, search) are served only from cache or require sign-in, under a strict rate class (OP-1).
- **Background work is leased and measured.** Maintenance, indexing, GC and deliveries are background jobs with leases, triggered by measured state, with progress visible to admins.
- **Speculation is bounded by capacity.** Queue depth never exceeds free runner slots, and wasted runner time is a tracked metric (SC-6).

## Growth path

The steps past one node are known and need no redesign: move blobs to S3, move the database to Postgres, run several stateless `braid serve` processes behind a load balancer with Postgres leases for the background jobs, and add runners. Before Postgres, the SQLite backend can split `meta.db` per owner if the write budget demands it. If Braid ever replicates, a node that cannot confirm it is primary stops accepting writes (OP-4).
