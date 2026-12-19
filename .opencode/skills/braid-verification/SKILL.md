---
name: braid-verification
description: Choose, implement, run, or review Braid correctness gates, scar-ledger coverage, deterministic simulation, property and Git differential tests, queue models, load budgets, and milestone acceptance evidence.
---

# Braid verification

Start from the claim being made. For each affected requirement, identify the failure it rules out, an independent expected result, the smallest test that distinguishes success from failure and the evidence required for acceptance.

Paths are relative to the repository root, three levels above this file. Locate **Correctness program**, **Scalability**, **Sequencing** and the relevant subsystem under `docs/design/` or in the Braid design document. Read the assigned issue, matching scar-ledger rows and current CI definitions. Use existing workspace scripts, manifests and CI commands to discover actual entry points. Never substitute a plausible command name for an available test.

## Plan the evidence

1. Map each acceptance criterion to its controlling decision, invariant, ledger row and test ID where applicable. The 15 system invariants and the individual ledger rows are distinct. Preserve the exact row IDs used in `ledger/`.
2. Establish the core reference model, properties and simulator workload before shell implementation. For the queue, build the TLA+ specification before the Rust core. For a regression, reproduce it on the prior revision when practical.
3. Run focused checks while iterating. Before acceptance, evaluate the required suites against the actual candidate revision. Record the base and candidate, and repeat affected review and verification if integration changes the candidate.
4. Check the assertion itself. A test must fail when the intended guarantee is removed. A tag, a successful process exit with zero selected tests, or a fixture copied from implementation output cannot establish the guarantee.

## Choose a method by failure mode

| Evidence | Use it to establish | Cadence in the design |
| --- | --- | --- |
| DST | Invariants under scheduling, crashes, retries and reordered events | Fixed and fresh seeds on every change, continuous soak |
| PBT | Agreement with a reference model across generated inputs and operation sequences | Every change |
| DIFF | Compatibility with stock Git across versions | Every change |
| ADV | Expected rejection and isolation behavior using the project's regression fixtures | Every change |
| LOAD | Latency, throughput, memory and scaling budgets | Constrained on every change, reference nightly, both for milestone closure |
| TLA+ | Queue safety and liveness under the specified transitions | Changes to the specification or `braid-queue` |

The full DST, PBT, DIFF, ADV and constrained LOAD suites gate integration from M0. During bootstrap, distinguish a missing harness from a successful run. Report the gap and its owning issue. An unavailable gate remains unverified. Do not create a waiver or silently narrow a gate to declare success.

## Deterministic simulation and persistence

Run the real cores and shell with `rt-sim`, virtual time, in-memory database and blobs, and scripted sandbox, object checker, resolver and agent. Keep real time, disk and sockets outside the simulated system.

- Generate the workload and schedule from the seed. Include the transition relevant to the issue and faults on either side of its commit or delivery boundary.
- Check safety after every step. Examples include reachability of published objects, valid protected-ref updates and isolation of repository data.
- Check liveness at quiescence. Each job should end once, queue entries should land or have an ejection reason, and outbox rows should be delivered or explicitly recorded as dropped.
- Preserve failing seeds, workload parameters and the smallest reproducing trace. Confirm that replay reproduces the failure. Retain a regression after the fix.

Run the same `Db` suite against each backend. Generate operation sequences and compare every observable result with the in-memory reference. Use interleavings to check per-ref linearizability and whole-operation atomicity. Establish the memory model's behavior from independent examples and properties.

Test real SQLite separately through the fault-injecting VFS. Reopen after selected write or sync failures and compare recovered state with the reference. For group commit, cover a failed operation among successful siblings and failure of the outer commit. Verify what callers observed as well as stored state. For migrations, exercise old fixtures, successful upgrades and restoration after failure.

## Specialized checks

- **Git.** Compare refs with reftable-backed `git update-ref --stdin` and `for-each-ref`. Compare push statuses, refs and objects, plus full, shallow, partial and incremental fetch results. Use the matching stock Git operation for merge, diff, blame and search. Compare object sets across repack and GC. Record versions and input history.
- **Queue.** Check `spec/Queue.tla` with TLC. Each broken variant must yield the expected counterexample. Replay TLC traces in Rust and check simulator traces against the specification's next-state relation. Cover policy and evidence changes between admission and landing. Check fair-scheduling liveness separately from safety.
- **Contracts.** Verify route action and loader requirements at compile time, parent-scoped database access, runtime import boundaries, dependency checks and generated-client freshness. Test the role, scope, actor and action table against its reference. Use the repository's existing ADV suites for the relevant boundary.
- **Web.** Use Vitest for local behavior and Playwright for flows, accessibility and artboard comparisons. Seed fixtures from the generated API contract. Capture the matching state, viewport and baseline. A refreshed snapshot requires an explained design change.

## Measure the correct budget

Use the profile specified by the design. Constrained means 1 vCPU, 512 MB RAM and slow disk, serving without a local runner. Reference means 4 vCPUs, 8 GB RAM and NVMe. Local measurements on other hardware are diagnostic.

Selected starting reference targets from **Budgets** follow. Check the current design and CI for revisions and additional paths.

| Workload | Target |
| --- | --- |
| 1,000 disjoint ref writers | 1,000 transactions/s sustained, p99 commit wait 50 ms |
| Branch create/delete with 1M refs versus 1K | Within 1.5× |
| Empty push | p99 server time 50 ms, 150 ms constrained |
| Event delivery to 1,000 streams | p99 250 ms |
| Queue step with 1,000 changes | 5 ms |
| First screen of 3,000-file diff | p95 server time 500 ms |
| 50-row list at 100,000 issues or pulls | p95 50 ms |
| Search over 1 GB of unique blobs | p95 200 ms, hard deadline 2 s |

Record profile, dataset, concurrency, duration, measured statistic, threshold and result. Preserve units and percentile. Report a missing threshold explicitly. A budget change requires its own rationale.

## M0 closure

Check WA-3 through WA-7, WA-11, AD-4 through AD-6, AD-9, AD-10, UP-1 through UP-3 and OP-6 against the ledger. Verify both database implementations and the in-memory Repo contract. Demonstrate fresh setup, two-factor sign-in and the empty shell, then exercise sign-in with crashes in the simulator. Include the M0 screens, both load profiles and any additional exit criteria from BRA-59.

For every handoff, give the candidate revision, actual commands, selected test counts, results and relevant seeds or artifacts. Separate passed, failed, skipped, unavailable and unimplemented checks. State exactly what remains unproven and whether it blocks the requested acceptance decision.
