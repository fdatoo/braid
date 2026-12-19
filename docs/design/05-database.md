# Database adapter and data model

The `Db` trait is a list of domain operations such as “commit ref transaction”, “record review” and “apply queue step”. It contains no SQL and no generic query builder. Each backend implements every operation in its own dialect and passes one conformance suite.

## Adapter contract

- **Operations are transactions.** Each trait method is atomic. Methods that combine several cores (a queue merge moves a ref, closes pull requests, updates issues and writes outbox rows) are single methods, so no caller can compose a half-finished state.
- **Loaders take the parent.** `get_comment(repo, pull, id)`, never `get_comment(id)`. The trait has no by-ID loader for any repository-owned object (WA-1). Missing and forbidden both return `NotFound` to callers without access (AD-10).
- **Numbers come from one allocator.** `alloc_number(repo, kind)` runs inside the insert’s transaction for issues and pull requests, including imports (RS-2).
- **Single-use things are consumed in the granting transaction.** OAuth codes, device codes, recovery codes, TOTP steps and invite tokens (AD-5).
- **No sentinel IDs.** “System” actors are an enum variant, never a magic user ID (CI-10).
- **Every list is paged and bounded.** Cursor pagination on an indexed key, with a hard page cap.

## SQLite backend

The SQLite backend uses three database files so that high-volume appends never queue behind forge state (D3).

| File | Holds | Why separate |
| --- | --- | --- |
| `meta.db` | All forge state: refs and ref log, pull requests, queue, issues, permissions, tokens, policy cache, the audit trail, the outbox | Everything that must change atomically with a ref lives together. |
| `stream.db` | Session events, job log chunk index, webhook delivery attempts | Append-heavy and large. Losing the tail on a crash is recoverable because sources re-send from their last acknowledged offset. |
| `search.db` | Trigram postings and full-text indexes | Derived. Can be deleted and rebuilt. |

Each file has exactly one writer connection, owned by a writer task, and a pool of read-only connections. All use WAL mode. The `meta.db` writer runs with `synchronous=FULL`.

The writer task implements group commit. Callers submit an operation and await its result. The writer opens `BEGIN IMMEDIATE`, runs queued operations one after another, each inside a savepoint so a failing operation rolls back alone, and commits when the queue is empty, when 64 operations have run, or after 2 ms, whichever comes first. One fsync therefore covers many ref transactions. Operations do no I/O other than SQL, so the writer is held for microseconds per operation.

This settles the ref store doc’s first open question. Whether one writer meets the 1,000-agent budget is measured in the first milestone. If it does not, the documented next step is one `meta.db` per repository owner, which the adapter can do without changing the trait, because no operation spans owners except the instance-wide outbox sequence.

IDs are UUIDv7 stored as 16-byte blobs. OIDs are stored as blobs. Timestamps are integer microseconds supplied by the `Clock` port.

## In-memory backend

`braid-db-mem` implements the trait over ordered maps with the same transactional semantics, plus hooks the simulator uses to crash between any two operations and to drop uncommitted state. It is the reference model the property tests compare other backends against.

## Tables

The schema, grouped by area. Columns are omitted where the name says enough.

| Area | Tables | Notes |
| --- | --- | --- |
| Identity | `users`, `orgs`, `org_members`, `credentials` (password hash, TOTP secret, passkeys), `recovery_codes`, `web_sessions`, `ssh_keys`, `access_tokens`, `device_grants`, `oidc_identities`, `invites` | Tokens store a hash and a prefix. `ssh_keys.usage` is `auth`, `signing` or both. |
| Repositories | `repos`, `repo_members`, `deploy_keys`, `repo_redirects`, `stars`, `forks`, `repo_secrets` (ciphertext only) | `repo_redirects` expire after 90 days for user renames and never for transfers. |
| Git | `refs`, `ref_log`, `pack_set`, `limbo_packs`, `lfs_objects`, `lfs_locks`, `push_holds` | `push_holds` are packs waiting on a session push approval. |
| Policy | `policy_versions(repo, tree_oid, parsed, valid, errors)`, `effective_policy(repo, version)` | Parsed from `.braid/` on the default branch. |
| Pull requests | `pulls`, `pull_revisions` (head, base, diff\_id per push), `reviews`, `review_comments`, `threads`, `evidence`, `landings`, `review_requests`, `pull_events`, `drafts` | `evidence` rows carry the key described under pull requests. `landings` record the rules and evidence that admitted each merged change, and whether a person has read it. |
| Stacks | `stacks`, `stack_layers(stack, position, pull)`, `restacks` | A pull request is in at most one stack. |
| Queue | `lanes`, `queue_entries`, `batches`, `batch_members`, `candidates`, `queue_runs`, `queue_events`, `freeze_windows`, `auto_merge` | `queue_events` is the full input log of the queue core, replayable. |
| Pipelines | `pipelines`, `jobs`, `job_leases`, `steps`, `artifacts`, `caches`, `checks`, `external_statuses`, `run_approvals`, environments, environment\_releases | `checks` is the per-commit view the merge box reads. |
| Runners | `runners`, `runner_slots`, `snapshot_leases` |  |
| Sessions | `agents` (from policy), `sessions`, `session_grants`, `permission_requests`, `session_links` (issue, pull, branch) | Events live in `stream.db` as `session_events(session, seq, kind, body)`. |
| Issues | `issues`, `issue_labels`, `labels`, `cycles`, `issue_relations` (parent, blocks, duplicate), `issue_events`, `comments`, `views`, `attachments` | `views` hold saved filters for issues and pull requests. |
| Notifications | `subscriptions`, `notifications`, `notification_prefs`, `connected_apps` |  |
| Integrations | `webhooks`, `webhook_endpoints_health`, `imports` | Delivery attempts live in `stream.db`. |
| Releases | `releases`, `release_assets` |  |
| System | `outbox`, `jobs_background`, `settings_instance`, `feature_flags`, `schema_migrations`, `quotas` | `feature_flags` changes are logged events (OP-6). |

## Blob store

`BlobStore` has five operations: `put(stream) -> hash`, `get(hash, range)`, `stat(hash)`, `delete(hash)` and `presign(hash, verb, ttl)`. Keys are SHA-256 of content. `put` hashes while writing to a temporary name and renames into place, so a partial write is never visible. The filesystem backend fans out by hash prefix under the data directory. The S3 backend maps the same keys to object names and returns presigned URLs scoped to one object with a short lifetime.

Access is never decided by the blob store. Owner tables (`pack_set`, `lfs_objects`, `artifacts`, `release_assets`, `attachments`, `caches`) say which repository owns which hash, and every download route loads the blob through its owner row (AD-7). Each owner table has a quota checked on write.

## Postgres backend

Postgres arrives after 1.0 as a second implementation of the same trait. It replaces the single writer with row-level compare-and-swap on `refs` and `SELECT ... FOR UPDATE SKIP LOCKED` for leases. Moving between backends is `braid instance export` followed by `braid instance import`, tested across every backend pair (UP-6).
