# Decisions made in this doc

These questions were open and are settled here. D40 to D45 follow Fynn’s decision on 2026-12-18 that changes land by rule and a person is required only where a rule names one. D3, D4 and D6 answer the open questions at the end of the ref store doc. Five are marked as the ones most worth a second look, because they change what users see or are costly to reverse.

| # | Decision | Why |
| --- | --- | --- |
| D1 | One binary with `serve`, `runner` and CLI roles. A modular monolith, not services. | Self-hosters run one thing. The simulator can run the whole system in one thread. |
| D2 | Pure cores behind a `braid-rt` runtime trait, with tokio in production and Braid’s own deterministic executor in simulation. Ambient time, I/O and randomness are banned by lint. | Simulation only works if it is designed in before the first line of backend code. |
| D3 | Three SQLite files: `meta.db` for everything that changes with a ref, `stream.db` for high-volume appends, `search.db` for derived indexes. One group-committing writer each. If the write budget is missed, split `meta.db` per owner. | Answers the first open question. Keeps ref, pull request and queue changes atomic while logs and session events never queue behind them. |
| D4 | Reftable export runs only in `braid repo export` and the differential tests, never on the push path or in the server. | Answers the second open question. Keeps `git fsck` the only server subprocess. |
| D5 | Braid implements upload-pack itself, protocol v2 only. | No stock git on the serving path, and the fetch path runs in the simulator. Protocol v2 has been git’s default since 2.26. |
| D6 | CI tree snapshots are held by the job’s lease, materialized from a runner-local content-addressed cache with a disk quota, and pinned on the server until every referencing job ends. | Answers the third open question. Ties snapshot lifetime to something that already expires safely. |
| D7 | SHA-1 repositories only in 1.0, with hash-agnostic types. | Keeps the first release’s test matrix to one object format. The types make SHA-256 an addition later. |
| D8 | gVisor is the default sandbox and Firecracker the second engine. Never a plain container. Hosted work is Linux only. | The canvas’s setup screen already assumes gVisor, and the ledger’s sandbox study found no gVisor escape in its window. |
| D9 | The Agent Client Protocol is the one agent protocol, for hosted and attached agents. Braid has no model client. Ask mode and every generated text are read-only ask sessions. | One integration covers Claude Code, Codex and others. Keeps the core deterministic and makes every model feature optional. |
| D10 | A push that needs approval is held on the server with its pack. Approving commits the ref. The agent does not push again. | A git push cannot reasonably block for minutes, and the approved bytes are exactly the bytes that were checked. |
| D11 | **Second look.** “Auto-merge” is the name for single pull requests too, replacing “Merge when ready”. CLI: `braid merge --auto`. | Fynn asked for the stack action to be renamed so it is clear what queueing does. One name for one behavior. The UI thread’s follow-up question on this was unanswered. |
| D12 | Landing evidence, a person’s approval included, is keyed on the diff’s identity, the base branch and the policy version, and it records the head SHA. With “dismiss on new commits” on, evidence survives only a rebase that changes no reviewed line. | Matches the two settings on the canvas. The queue tests the final tree, so a no-diff rebase cannot land untested code. |
| D13 | **Second look.** Path lanes relax “the exact tested commit” to “the tested tree on the lane’s paths, with a proof that other lanes touched nothing in it”. They are off by default. Merge-then-verify is allowed only on explicit path lanes. | Partitioned queues cannot keep the strict form. Saying so, and asserting the weaker form at runtime, is better than a hidden gap. |
| D14 | No synthetic batch merge commits. History is linear for squash and rebase, and batch markers come from the ref log. | Simpler history and exact fast-forwards. The commits screen still shows batches. |
| D15 | Policy is read from the default branch only. UI saves land through a validating config lane, maintainers only. Pull requests that touch `.braid/` need a maintainer’s approval. | A change cannot rewrite the rules that judge it, and an invalid policy cannot land. |
| D16 | **Second look.** Pipelines use Braid’s own TOML format with no GitHub Actions compatibility. | Actions semantics carry the `pull_request_target` and mutable-tag problems the ledger lists. A small format keeps the sandbox an allowlist. |
| D17 | Server-sent events and POST are the only transports, for browsers, runners and attached agents. No WebSockets. | Works through any reverse proxy, resumes with `Last-Event-ID`, and is easy to simulate. |
| D18 | One public REST and JSON API with generated OpenAPI and TypeScript client. The UI uses only it. No GraphQL and no GitHub API compatibility. | One surface to authorize and test. Agents and the CLI get everything the UI has. |
| D19 | Markdown, code and diffs reach the browser as typed data, never as HTML. | Removes the stored-XSS class at the source. |
| D20 | User content is served from a separate content origin, with a sandboxed same-origin fallback and a warning when only one hostname exists. | The ledger asks for a separate origin. Some self-hosters have one hostname. |
| D21 | Code search is Braid’s own trigram index keyed by blob hash, over default branches. Issues and pull requests use SQLite FTS5. | Exact results, one index entry per unique blob, and no extra service. |
| D22 | Owners are users or minimal organizations. Roles are reader, member, maintainer and instance admin. No teams in 1.0. | The canvas shows an owner picker and transfers. Personal scale does not need teams. |
| D23 | Sign-in is password with TOTP, passkeys, OIDC and device approval. No SAML and no inbound email. First-run setup needs a token from the server log. | The ledger marks SAML and inbound email as avoidable risk. The setup token stops a stranger claiming a fresh instance. |
| D24 | SSH signatures only. Braid’s instance key signs commits Braid creates and attests pushes by sessions. | Explains the canvas’s “Signed by Braid for session” line without rewriting agent commits. |
| D25 | Issues and pull requests have separate number sequences. Issues carry the repository prefix. Cycles are per repository. | Matches `BRD-421` and `#1284` on the canvas. |
| D26 | Notification channels are inbox, outbound email and connected apps. Tandem is one connected app. | Keeps the open source forge free of a hard dependency on one assistant. |
| D27 | Out of scope for 1.0: wiki, federation, package registries, Pages, mirrors, SAML, inbound email, GPG, multi-node. | None is needed by the canvas, and each has its own advisory history. |
| D28 | Forks are in scope, late. They share storage and never share access. | The canvas refers to forks in three places. |
| D29 | **Second look.** Braid is licensed AGPL-3.0-or-later. | The canvas’s sample repository shows AGPL-3.0, and network copyleft suits a self-hosted forge. This is cheap to change only before the first outside contribution. |
| D30 | Linux on x86-64 and arm64 is fully supported, and macOS runs the server without hosted sandboxes. The floor is 1 vCPU and 512 MB. | The ledger asks for budgets on the smallest supported hardware. |
| D31 | Checks are Braid pipeline jobs plus an external status API. | Lets other CI report without Braid running it. |
| D32 | All forge-side git edits (web commits, merges, restacks, conflict resolution) act on objects in process. No working tree. | Closes the symlink class that broke four forge features in the ledger. |
| D33 | Braid never resolves a code conflict on its own, in restacks or in the queue. | Fynn agreed this for stacks. The same rule everywhere is easier to trust. |
| D34 | Runner slots go to queue runs, then protected-branch pipelines, then interactive sessions, then pull request pipelines. | Keeps the default branch moving, then keeps people from waiting. |
| D35 | The front end has one data layer: a resource cache fed by the generated client and kept fresh by events, with optimistic writes only for cheap reversible actions and drafts in IndexedDB. | No polling, and the offline and signed-out artboards need local drafts. |
| D36 | Screens are built per milestone against the real API, with a fixture server generated from the OpenAPI document until endpoints exist. | UI and backend stay in step, and fixtures become test data. |
| D37 | Import supports GitHub only in 1.0. | It is the only import the canvas offers. |
| D38 | Queue defaults: serial shape, retry a failed check once, bisect on batch failure, one hour limit, `auto` speculation available. | Matches the settings artboard, and adapts depth to runner capacity. |
| D39 | The emergency merge is admin-only, fast-forward only, logged and announced. | An explicit door is safer than people finding their own. |
| D40 | Landing and pipeline trust are separate questions. Agent-authored commits run in the untrusted tier, with no secrets, until they are on a protected branch. Whether they land is decided by landing rules. A session may enable auto-merge, and only Braid moves a protected branch. | A person’s click on every agent change does not keep up with what agents produce, and it answered two questions with one gate. The sandbox tier protects the host and the secrets. Landing rules protect the branch. |
| D41 | What a change needs before it lands is set by landing rules in review.toml, matched on paths, size, class and author. Evidence is checks, agent reviews and human reviews. Every matching rule applies, and every change needs at least one passing check. | Requiring a person on every change is the pattern agentic development is leaving. A rule keeps a person where their attention is worth its cost and nowhere else. |
| D42 | Agent reviews come from review sessions that Braid starts: read-only, with no push, secrets or network, run as the repository’s reviewer. An author can neither start nor prompt its reviewer, and policy can require a different agent. | A second reader is worth something only if it is independent. An author that can steer its reviewer has reviewed itself. |
| D43 | Changes that land without a person are listed as landed, unread, with one-step revert. Braid reverts by itself when such a batch turns the default branch red. | Human review moves after the merge and does not disappear. A cheap, checked revert is what makes landing first acceptable. |
| D44 | Second look. Secrets belong to environments, each with a release rule: auto, read or approve. New environments start as read, so deploy credentials wait for a person unless the owner chooses auto. | Once unread code is on the default branch, anything that runs there with secrets runs that code. The environment is where the owner accepts or refuses that, and read is the cautious start. |
| D45 | New repositories start on the “Agents land” preset: checks plus one independent agent review, and a person for large agent changes, outside contributors and anything under .braid/. The .braid/ rule is built in and cannot be removed. | Fynn chose this over a person-by-default preset. The built-in rule is the one gate that must hold, because without it an agent could admit a change to its own rules. |
| D46 | Accept private reports through GitHub security advisories and acknowledge them within three business days. Support `main` until the first stable release, then the latest stable release. | GitHub hosts the repository and keeps the report and coordination private. The deadline gives reporters a clear expectation from the first public push (AD-13). |
| D47 | Five failed passwords for a normalized login and source address pair pause that pair for 15 minutes. Unknown logins get the same failure response and pause. Separate bounded prehash limits apply per source address, and distributed attempts are throttled per account. | A pair pause stops single-source guessing without locking the account for every address. Prehash limits bound expensive hashing work, and per-account throttling catches many-source attempts without letting one source cause a global lockout. (BRA-25) |
| D48 | While no account exists, each startup rotates the setup token, invalidates the previous token hash, and prints a fresh token. Only a hash is stored, never a retrievable token. The first admin claim consumes the token and creates the admin account and a signed-in session in one transaction, then closes the setup routes. Step 2, the instance URL, is completed in authenticated admin settings. | Rotation means a token printed by an earlier start cannot be used after a restart. Hash-only storage means a stored value cannot be replayed as a token. The atomic claim prevents a race that creates an account without a session or a session without an account, and step 2 keeps the admin signed in instead of leaving setup open. (BRA-51) |
| D49 | Initial M0 LOAD budgets: a single active password plus TOTP flow with production hashing has a p95 of 1 s on the constrained profile and 500 ms on the reference profile, excluding enrollment and think time, with sample counts recorded and concurrency measured separately. Event delivery to 1,000 streams has a p99 of 250 ms on both profiles. | A single-flow budget measures the authentication path without claiming concurrent capacity. Excluding enrollment and think time keeps the number on sign-in work. The same SSE budget on both profiles prevents the constrained floor from becoming a weaker target. These are starting budgets, not measured results. (BRA-59) |
| D50 | `braid admin audit --data PATH` is a local operator read, authorized by filesystem access to the instance database. Remote audit reads use the normal admin API and application authorization. | An operator can inspect a stopped instance without starting or modifying it. Client commands still use the public API. (BRA-44) |

## Canvas updates this doc implies

- Rename “Merge when ready” to “Auto-merge” on single pull requests, the command menu and the shortcuts dialog.
- Remove the Wiki switch from General settings.
- Change the sample repository’s contents and language bar from Go to Rust.
- Add a line to the Merge queue settings lanes block saying what path lanes give up.
- Label the notification matrix’s third column with the connected app’s name.

Landing by rule adds these:

- Replace the required approvals control in Pull requests settings with the landing rule editor and its three presets.
- List matched rules and missing evidence in the merge box, and add the “Landed by rule” line to merged pull requests.
- Add the “Landed, unread” inbox view with Mark read, Comment and Revert.
- Show review sessions on the pull request and in the sessions list.
- Add environments and their release rules to Pipelines settings.
- Change the session start example from “push: ask” to “push: allow”, and the session panel’s “Merge: never” to “Merge: by rule only”.

## Sources

- [Braid UI canvas](https://claude.ai/artifact/HvkvRgSkZwxdAQTs1vQgFb), read 2026-12-18, including the front-end map and stacked pull request artboards.
- [Braid scar ledger](https://claude.ai/artifact/5niZqSwyrgnxn1BUX8EHjc). Row IDs in this doc refer to it.
- [Braid ref store and fetch serving](https://claude.ai/artifact/7q5jARu8qRbGYpCrE6HTse), including its Decisions table.
- [Agent Client Protocol](https://zed.dev/acp), read 2026-12-18 for its license and the agents that support it.
- [gitoxide crate status](https://github.com/GitoxideLabs/gitoxide/blob/main/crate-status.md), read 2026-12-18. The page lists features without clear done markers, which is why M1 begins with an audit.
