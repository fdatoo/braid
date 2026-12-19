# Merge queue

The queue is the only way a protected branch moves. It builds candidate commits, tests them, and fast-forwards the branch to a candidate that passed. Its core is a pure function `step(QueueState, QueueEvent) -> (QueueState, Vec<QueueEffect>)` that mirrors a TLA+ spec written before the code.

## Shape: two dials and four presets

| Preset | Changes per run | Speculation depth | Behavior |
| --- | --- | --- | --- |
| Serial (default) | 1 | 0 | One change at a time, each tested on the real tip. |
| Batch and bisect | up to N (default 8) | 0 | Group compatible changes, test once, split on failure. |
| Train | 1 | D, or `auto` | Each entry tested on top of everything ahead of it, in parallel. |
| Custom | N | D | Any combination. |

`auto` depth starts at the lane’s free runner slots, grows by one per green merge and halves on each failure, and never exceeds the slots available (MQ-21, SC-6).

## Lanes

A lane is a queue for one target branch. Every protected branch that merges through the queue has a default lane. `queue.toml` may add path lanes for a branch: an ordered list of path patterns, each with its own shape. A change belongs to a path lane only if every file it touches matches that lane. Otherwise it goes to the default lane.

Path lanes trade a guarantee for throughput, and the trade is stated here because it bends invariant 1 (D13). With a single lane, the branch fast-forwards to the exact commit that was tested. With path lanes, two lanes test in parallel against the same tip, and when one lands the other’s candidate no longer sits on the tip. Braid then builds the landing commit by combining trees: paths inside the lane come from the tested candidate, and paths outside it come from the current tip. Before the ref update it proves that the other lanes’ landed changes touched no path in this lane and that this lane’s changes touched no path outside it. The runtime assertion becomes “the new tree equals the tested tree on the lane’s paths and the previous tip everywhere else”. Path lanes are off by default, and the settings page says what they give up.

A path lane can also be set to “merge, then verify”: changes land immediately and are tested after, with an automatic revert pull request on failure. It is accepted only for lanes whose patterns are explicit paths, never for the default lane.

## Entries, batches and candidates

- A **queue entry** is one change or one stack unit, with the actor who enqueued it, its merge method and its recorded head OIDs. If any head moves, the entry is removed with reason `head_changed`.
- A **batch** is an ordered set of entries tested by one run. The batcher walks the lane in queue order and adds an entry if it is compatible with the batch under the policy’s grouping rule (“disjoint files” by default). An incompatible entry is skipped for this batch and marks its files as touched, so nothing that overlaps it can pass it (the bug the canvas’s own ask-mode example describes).
- A **candidate** is the commit a run tests. For batch `k` with speculation, its base is the candidate of batch `k-1`, otherwise the lane’s branch tip. Braid applies each entry in order with its merge method: squash makes one commit per change, rebase replays the change’s commits, merge commit adds a merge. Braid signs what it creates. The candidate is written to `refs/braid/queue/<lane>/<batch>` and never rewritten. The batch records the candidate OID, its tree hash and its base OID.

History stays linear for squash and rebase. Braid creates no synthetic “batch” merge commit. The commits screen shows a batch marker row drawn from the ref log entry (D14).

## Checks in two tiers

`queue.toml` names checks that must pass before a change may enter (cheap: build, lint, unit) and checks that run only on candidates (expensive: integration, end to end). The required set for a run is fixed when the batch forms. Each required check is either dispatched or recorded as not applicable, and a run that is missing a result at its deadline fails with reason `check_missing` (MQ-9). Candidate runs use the pipeline definition from the target branch and the `candidate` trust tier: they read the protected cache, write a per-batch cache that is promoted only if the batch merges, and never receive environment secrets.

## Outcomes

| Event | What the queue does |
| --- | --- |
| Run passes | Inside one transaction: re-evaluate `mergeable` for every member, verify the candidate rules below, fast-forward the branch, mark members merged, update linked issues, write outbox rows. If any member is no longer mergeable, the batch is re-formed without it. |
| Run fails, one entry | Retry policy first (“retry a failed check once”). Then eject with a typed reason and the failing job. |
| Run fails, several entries | As policy says: bisect (split in queue order, retest halves, repeat), eject all, or retest each alone. Only an entry a failure is attributed to is ejected. The rest are re-batched on the current tip (MQ-7). |
| A batch ahead fails (speculation) | Batches behind it are cancelled and rebuilt on the new base. They are never ejected for it. |
| Entry exceeds the time limit | Ejected with reason `timeout`. |
| Runner lost or run never starts | The scheduler’s lease expires and the run is redispatched. The entry is not ejected. |
| Ejection | The author is always notified. If policy says so, a fix session starts with the failure as its prompt. |

Flaky tests are handled by explicit settings: retries per check, and a quarantine list of checks that still run but cannot eject (MQ-18). Wasted runner time from retries and restarts is measured and shown on the queue page.

## The merge step

The only code that can move a queue-protected branch is `RefStore::commit` with cause `queue_merge` or `emergency_merge`. For `queue_merge` it asserts, inside the transaction:

1. The batch’s run passed, and every required check has a passing result recorded for exactly the candidate OID.
2. The new OID is the batch’s candidate, or for path lanes the tree-combined commit described above.
3. The branch’s current OID is the candidate’s recorded base, or for path lanes an OID reached from that base only by other lanes’ merges.
4. The new commit’s tree hash equals the tested tree hash (single lane), or equals it on the lane’s paths.
5. Every member’s `mergeable` is true now, including its landing evidence. The rule IDs and evidence rows that admitted each member are stored with the ref log entry.

A failed assertion aborts the update, pages maintainers through the inbox, and pauses the lane. This is the runtime form of the invariant GitHub broke in April 2026 (MQ-1).

## Controls

- **Pause** holds merges. Testing continues, and a passing batch is marked “held, will merge on resume”. Pausing takes a reason, shown on the queue page and every merge box.
- **Freeze windows** are scheduled pauses from policy.
- **Dry run** is per lane. Runs are reported and nothing merges.
- **Jump** moves an entry to the front, cancels and rebuilds what is behind it, and requires a reason. The confirmation shows how many entries will be retested. Who may jump comes from policy.
- **Remove** takes an entry out. Its author or a maintainer may do it.
- **Emergency merge** is for instance admins. It still requires a fast-forward and still writes the ref log, and it shows the “Merged without the queue” toast, an inbox item to maintainers and an audit entry (MQ-19).
- **Default branch is failing.** Braid runs the pipeline on every commit that lands outside the queue, and push-triggered jobs on every batch the queue lands. If it fails, the lane shows the red banner with the commit and offers “Revert”, which opens a revert pull request that enters at the front. With auto\_revert on, Braid opens and queues that revert itself when the failing batch landed without human evidence.

Every control is its own `Action` with its own permission check (MQ-13).

## Stacks in the queue

With “queue a stack as one unit” (the default), the armed layers enter as one entry. The candidate applies the layers bottom first, one commit or commit series per layer, and the run tests the top. On success the branch fast-forwards once and every layer is marked merged in order. On failure, “bisect by layer” retests the stack one layer down until a prefix passes. The passing prefix lands, and the failing layer and everything above it are ejected back to their authors. “Eject the stack” is the alternative setting. With “layer by layer”, each layer is its own entry, and a layer can only be enqueued when the layer below it is merged or ahead of it in the same lane.

## Specification

`spec/Queue.tla` models entries, batches, speculation, lanes, jumps, pauses, freezes, ejections, head changes, evidence withdrawal, policy edits, runner loss and flag flips, with batch size and depth as constants. Properties:

- **Safety.** The branch only advances to a tested candidate (MQ-1, MQ-3). No merge happens while any gating condition is false (MQ-2, MQ-6). Entries merge in queue order unless jumped, and a jump never lands an untested combination (MQ-5). A failure at position `k` never ejects positions that the failure is not attributed to (MQ-7). In every reachable policy state, a change that touches .braid/ merges only with a maintainer’s evidence, so no sequence of rule-admitted merges can loosen the rules (D15).
- **Liveness.** Under fair scheduling, every entry eventually merges or is ejected with a reason (MQ-4, MQ-9).

Each property has a broken variant of the spec that must produce a counterexample (MQ-15). The Rust core is tied to the spec in both directions: TLC-generated traces are replayed against `braid-queue`, and traces from the simulator are checked against the spec’s next-state relation.
