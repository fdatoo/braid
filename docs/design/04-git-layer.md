# Git layer

A push becomes visible only when its ref log transaction commits, and that transaction can only point at objects that are already stored, checked and durable. Everything else in this section follows from that ordering.

## Ref log

Two tables hold all ref state.

- `refs(repo_id, name, name_folded, oid, version, updated_seq)` is the current value of every ref. `(repo_id, name_folded)` is unique, which makes names unique after case folding (RP-4). A second check rejects a name that is a path prefix of an existing ref.
- `ref_log(repo_id, seq, txn_id, name, old_oid, new_oid, actor, principal, cause, cause_ref, attestation, at)` is append-only. `seq` is per repository and dense. `cause` is a closed enum: `push`, `web_edit`, `queue_merge`, `queue_candidate`, `restack`, `settings`, `emergency_merge`, `branch_delete_after_merge`, `import`, `revert`, `admin`. `cause_ref` points at the pull request, batch, session or request that explains it.

`RefStore::commit(txn)` takes a list of `(name, expected_old, new)` updates and applies all or none. For each update it compares `expected_old` with the stored `oid` and fails that transaction on mismatch. It never takes a repo-wide lock and never waits on another ref. `repos.ref_seq` is bumped in the same transaction, so “has this repository changed” is one integer comparison (SC-2).

Ref namespaces:

| Namespace | Writer | Visible to fetch |
| --- | --- | --- |
| `refs/heads/*`, `refs/tags/*` | People and sessions, subject to branch rules | Yes |
| `refs/pull/<n>/head` | Braid, on every push to a pull request’s branch | Yes |
| `refs/braid/queue/<lane>/<entry>` | The queue only. Immutable once written (MQ-16). | Yes, to runners and readers |
| `refs/braid/keep/<oid>` | Braid. Pins every commit a review comment, approval, run or session event refers to (RS-4). | No |
| `refs/braid/stack/<id>/<n>/base` | Braid. The previous base of a layer during a paused restack. | No |

## Object storage

Git objects live in immutable pack files in the blob store, each with its index. A repository’s `pack_set` table lists its packs. Object lookup goes through an in-memory multi-pack index per repository, rebuilt from `pack_set` and cached. Loose objects do not exist. Web edits and queue commits write small packs.

Braid stores SHA-1 object IDs in 1.0. `Oid` is a variable-length type and the hash kind is a repository column, so SHA-256 repositories are a later addition and not a migration (D7).

## Push: receive-pack

Braid implements the server side of `git-receive-pack` over SSH and smart HTTP in `braid-proto`, on gitoxide’s packet-line and pack crates.

1. **Advertise.** Refs the actor may read, plus capabilities: `report-status-v2`, `atomic`, `push-options`, `ofs-delta`, `side-band-64k`, `delete-refs`, `object-format`. Push options are parsed into a typed struct with a fixed set of keys. Unknown keys are rejected, and no option can change a setting (RP-6, AD-3).
2. **Authorize early.** For each command, `authz::decide` runs per ref with the live policy before any pack bytes are read. A push that will be refused fails in milliseconds. Permissions are never reused across refs (AD-2).
3. **Receive.** The pack streams into a quarantine area in the blob store under a size cap and a memory cap. Exceeding a cap fails with a message naming the limit (SC-4).
4. **Index and check.** gitoxide indexes the pack in-process, resolving thin-pack bases against the repository. A connectivity check proves every new ref target is fully reachable using the quarantined pack plus existing packs. Then `git fsck --strict` with the hosting checks runs on the quarantined pack as a subprocess with a deadline, an empty environment and a fixed argument list. gix-fsck runs alongside it, and any disagreement is logged as a finding (RP-8).
5. **Policy checks.** Branch rules, signed-commit rules, file size limits, and the session’s branch scope. Any check that errors rejects the push (AD-2).
6. **Promote.** The pack moves from quarantine to the repository’s pack set and is fsynced. This is a blob rename plus one row.
7. **Commit refs.** One `RefStore::commit`. With `atomic`, all updates share a transaction. Without it, each ref is its own transaction and gets its own status line.
8. **Report and fan out.** Status goes back to the client. The outbox rows written in step 7 drive pull request updates, pipelines, restacks and events.

If the process dies anywhere before step 7, no ref has moved and the orphaned pack is collected later. Nothing is left that can block the next push (RP-1).

A push from a session whose policy says “ask” stops after step 6 and is covered under agent sessions.

## Fetch: upload-pack

Braid also implements `git-upload-pack` itself, protocol v2 only (`ls-refs`, `fetch`, with `shallow`, `filter` for partial clone, `ref-in-want`, `wait-for-done`), so no stock git runs on the serving path (D5). Protocol v0 clients get a clear error naming the minimum git version.

Pack generation uses gitoxide’s object counting and pack writing where they exist and Braid code in `braid-git` where they do not. The first task of the git milestone is an audit of gitoxide’s current coverage (thin packs, delta reuse, bitmaps, multi-pack index writing). Each gap Braid fills gets a differential test against stock git.

Serving is built in three steps, each gated by a load budget:

1. **Reuse.** Objects are copied from stored packs without recompression when the stored delta base is also being sent.
2. **Pack cache.** Generated packs are cached in the blob store keyed by `(repo, wants, haves, filter, shallow)`, with a size quota enforced on write (OP-2). Many identical CI or agent fetches share one generation.
3. **Reachability bitmaps and geometric repacking.** Braid writes bitmaps over its multi-pack index and repacks geometrically when measured pack counts cross a threshold. A repack proves the merged pack holds exactly its inputs’ objects before the swap (SC-5).

## Reads without cloning

Most machine reads never touch upload-pack.

- **Tree snapshots for runners.** A job asks for `(repo, commit)` and receives a manifest of paths, modes and blob OIDs. The runner materializes it from its local content-addressed cache, fetching only blobs it lacks, and mounts it read-only as the lower layer of the job’s overlay. A snapshot is held by the job’s lease. When the lease ends, the mount is removed. Cached blobs are evicted least-recently-used under a disk quota. The commit stays pinned on the server by a `refs/braid/keep` entry until every job that references it has finished (MQ-17) (D6).
- **Read API.** File at commit, tree listing, diff of two commits, merge base, blame, log for a path, and “which refs contain this commit”. Agents and the CLI use these in place of clones.

## Diff, merge and blame

All three run in-process on git objects, never on a working tree (RP-7, RS-6, AD-12) (D32).

- **Diff** is computed per file pair and streamed. The API pages by file and caps lines per file, with “load more” for the rest (RS-5). Results are cached by `(old tree, new tree, options)`.
- **Merge** is a three-way tree merge that returns either a tree or a typed list of conflicts. It backs mergeability, queue candidates, restacks, squash, rebase, revert and the browser conflict editor. Mergeability is a function of `(head, base)` and is recomputed whenever either moves (RS-3). A differential test compares every result with `git merge-tree`.
- **Web commits** (edit README, resolve conflicts, apply suggestion, add a file) build blobs, trees and a commit in memory, write one small pack, and go through the same `RefStore::commit` path with cause `web_edit`.
- **Blame** is cached by `(commit, path)` and honors `.git-blame-ignore-revs`.

## LFS

The LFS batch API and the locks API are implemented in `braid-proto`. Objects are stored once per hash in the blob store, and `lfs_objects(repo_id, oid, size)` records which repositories own which objects. Every download and every “already exists” upload checks that row for the caller’s repository (CVE-2026-28740 class). Uploads verify the SHA-256 of the received bytes on every path, including when the object already exists (AD-11). Transfer tokens are short-lived, name the real principal and one `(repo, oid, verb)`, and are re-checked against live permissions when used (WA-5). Lock operations take `(repo, lock_id)`.

## Maintenance and garbage collection

Maintenance is triggered by measured state (pack count, cache size, unreachable bytes), runs as leased background jobs, and never holds a write transaction while it works.

Garbage collection is two-phase (OP-3). Mark computes reachability from every row in `refs`, including the `keep` namespace, at a recorded `ref_seq`. Objects unreachable at that point move to a limbo pack. Limbo packs are deleted only after a grace period and only if no push that started before the mark is still in flight. Any object a later push turns out to need is restored from limbo. LFS objects and pipeline artifacts follow the same mark, grace, delete cycle against their own owner tables.

## Export

`braid repo export <repo> <dir>` writes a standard bare repository: the packs as they are, and the refs from the `refs` table. It is an offline admin command, not part of the server. With stock git installed it replays the ref log through `git update-ref --stdin` into a reftable repository. Without it, it writes `packed-refs`. The differential test suite uses the reftable path on every change and compares `for-each-ref` output byte for byte (D4).
