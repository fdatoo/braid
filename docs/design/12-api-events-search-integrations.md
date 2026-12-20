# API, events, search and integrations

Braid has one public HTTP API, and the web app, client commands and agents all use it. There is no private API behind the UI (D18). Local operator commands can work without a running server (D50).

## API

- **Shape.** JSON over HTTP under `/api/v1`, resource-oriented: `/repos/{owner}/{repo}/pulls/{n}`, `/repos/{owner}/{repo}/queue/lanes/{lane}`, `/sessions/{id}/events`. Request and response types are Rust structs. An OpenAPI document and a TypeScript client are generated from them at build time, and CI fails if the checked-in client is stale.
- **Route table.** Every route is declared once with method, path, `Action`, resource loader, body type, rate-limit class and deadline. Authorization runs before the handler body. A handler receives already-loaded, already-authorized resources.
- **Errors** are typed: a stable `code`, a human message and a request ID. The 500 screen’s “Details for an admin” block shows that ID. 404 covers both missing and not visible, with identical status, body and headers (AD-10). The “Did you mean” list on the 404 screen only suggests repositories the viewer can read.
- **Writes** accept an `Idempotency-Key`. Settings and other edits that could clobber use `If-Match` with a version, which is what produces the “main moved since you opened this page” conflict.
- **Limits.** Every route has a body size cap and a deadline. Lists are cursor-paged with a maximum page size. Rate limits are per actor and per address, with a stricter class for unauthenticated requests (AD-4, OP-1).
  HTTP token buckets charge the verified actor or, for unauthenticated traffic, the TCP peer IP. Ordinary unauthenticated reads and writes share a stricter address budget; rejected credentials also spend that budget. Setup and sign-in charge the peer before credential verification, then also the actor if authenticated. Use `Setup` and `SignIn` for these routes, `Read` for ordinary API reads, `Standard` for other operations, and `Health` for cheap infrastructure probes. Admission precedes body buffering, resource loading and password work. The HTTP limiter is independent of the D47 password verifier limits.
  The HTTP limiter returns the typed `429 rate_limited` response with `Retry-After` in whole seconds, rounded up. See [operator settings](16-self-hosting-and-operations.md#http-rate-limits) for defaults and saturation behavior.
- **Web security.** A strict Content Security Policy with no inline script, no third-party origins, and `frame-ancestors 'none'`. The app sets no HTML from strings anywhere (WA-11).

The HTTP adapter returns a typed `431 headers_too_large` with a request ID
when a parsed request exceeds the API's header count or decoded size budget.
The HTTP parser's hard safety limits remain separate. If a head cannot be
parsed, exceeds a hard limit, or never arrives in full, the connection may
close or receive a bare HTTP error. These are pre-request transport failures,
not API errors. They are logged by reason without raw request or parser
diagnostics, and have no request ID.

Browser session mutations accept the request key but do not yet persist retry outcomes. After an uncertain result, fetch the live session list rather than retrying bulk revocation, which could affect newly created sessions.

TOTP enrollment does not replay responses by request key. Confirmation is single-use and only its committed success response contains recovery plaintext.

The password form reports `invalid_credentials` with `remaining`, `paused` with an absolute `until` in Unix microseconds, `prehash_limited`, and `unsupported_protocol` as typed form outcomes, distinct from the HTTP limiter's 429. Transport, continuation authentication and authorization failures use the normal API errors. The client must not follow a password response with a session request unless it reports `signed_in`; `second_factor_required` issues no web session. Password attempts are not replayed by `Idempotency-Key`.

## Rendered content is data

The server never sends HTML for user content (D19).

- **Markdown** is parsed on the server into a typed tree of allow-listed nodes (paragraph, heading, list, code, link, image, table, mention, issue or pull reference, suggestion). Link targets pass a scheme allow-list after parsing (WA-10). The client renders the tree with Solid components.
- **Code** is highlighted on the server into token spans per line, cached by blob hash and grammar version.
- **Diffs** arrive as structured hunks with tokens.
- **Renderers are pure functions of bytes.** No renderer has file or network access, and there is no include directive (WA-13).

## Content origin

Raw files, artifacts, attachments, release assets and avatars are served from a separate content origin, with `Content-Disposition: attachment` or a small allow-list of inert types, `X-Content-Type-Options: nosniff`, and by one handler (WA-12, CI-15). Setup asks for a second hostname for this. If the operator has only one hostname, the same handler serves under `/-/content/` with a `Content-Security-Policy: sandbox` header, and the admin page shows a warning (D20). Download URLs are short-lived, signed, and name one blob through its owner row.

## Live events

The browser opens one server-sent event stream per tab at `/api/v1/events` and POSTs a list of topics to subscribe to: a repository’s pull requests, one pull request, a lane, a session, a pipeline run, the viewer’s inbox. Events are thin: a resource key, a kind and a sequence number. The client refetches or patches its cache from them.

Events come from the outbox, so they carry the instance sequence number. On reconnect the client sends `Last-Event-ID` and the server replays from that point, or tells the client to refetch if the gap is too old. Each event is filtered by `authz::decide` for the subscriber at send time. Session events and log chunks are the two high-volume streams, and they are served from `stream.db` with their own per-resource offsets.

The offline banner is driven by this stream’s state. Server-sent events and POST are the only transports in the system, for browsers, runners and attached agents alike (D17).

In M0 the stream takes a browser session cookie and supports only the viewer's
`account` topic. Each successful GET starts with a named `stream` frame and
the JSON data `{"stream_id":"<uuid>"}`. After each connection, including an
automatic reconnect, POST `{"topics":["account"]}` to
`/api/v1/events/{stream_id}/topics` with valid CSRF proof. The response
echoes the replacement. `{"topics":[]}` pauses delivery. Each stream belongs
to its viewer account, and a missing or foreign stream returns the same 404.
The UI owns one connection per tab. The server permits eight per account
and 1,024 overall.

The `stream` frame establishes the instance cursor, either the head captured
at fresh admission or the exact position from `Last-Event-ID`. No changes
are sent before topics arrive. A `change` frame carries only `resource_key`
(`account:<user_id>`), `kind` (`account_changed`) and `sequence` (a decimal
string matching the SSE `id`). Resume is exclusive. If history was pruned,
the named `refetch` frame carries `{"reason":"cursor_expired"}` and sets the
SSE ID to the committed head. Refetch account state when that frame arrives,
then continue listening. Invalid or future cursors return a typed 400.
Keepalives are SSE comments and do not change the cursor. A failed live
session or authorization check closes the stream, and disconnects release
their registrations. Stream IDs and topics are never persisted.

## Notifications and inbox

`braid-notify` turns outbox events into notifications using subscriptions (author, reviewer, assignee, mentioned, watching) and the routing in `notify.toml`. A notification row belongs to one user and references its subject through the subject’s parent. It has `unread`, `done` and `snoozed_until`. The inbox’s split view loads the subject through the normal API, so approve and request changes from the inbox are ordinary review calls.

Kinds the canvas shows: review requested, changes requested, approved, mentioned, an agent is waiting on you (with an inline Approve), ejected from the queue, release published, default branch failing, restack conflict, landed unread (a daily digest by default), reverted automatically. Each kind has a per-user channel matrix: inbox, email, and connected apps.

- **Email** is outbound only, through SMTP settings. Braid accepts no inbound email (RS-1).
- **Connected apps** are access tokens with `inbox:read`. An app reads the inbox through the API and the event stream, and can act (approve a push) with the scopes it holds. Tandem is one such app, and the settings column is labeled with the app’s name (D26).

## Webhooks

Repository webhooks deliver outbox events as signed JSON. The secret is only ever an HMAC key and never appears in any outgoing byte (WH-7). Deliveries go through `braid-net::Outbound`, which resolves the host, rejects any address that is not provably public (all IANA special-purpose ranges, including CGNAT and NAT64), connects to the IP it checked, and follows no redirects (WH-1 to WH-4). An allow-list in instance settings lets a self-hoster permit named internal hosts.

Each endpoint has its own delivery queue, bounded retries with backoff, health tracking and automatic disable after sustained failure, so a dead endpoint cannot delay a healthy one (WH-8). Stored response bodies are truncated and visible only to maintainers. Queued deliveries never expire silently: timers pause while the worker is paused, and anything dropped is recorded (OP-5).

## Search

Search is derived data behind a `SearchIndex` port, stored in `search.db`, rebuildable from scratch (D21).

- **Code.** A trigram index over unique blobs, keyed by blob hash, so a blob is indexed once however many branches, forks or agent branches contain it (SE-4). Each repository’s default branch has a manifest mapping paths to blobs at one commit. A query is planned into trigram lookups, then every hit is verified against the literal bytes with a linear-time regex engine, so substring and regex results are exact (SE-2). Results name the commit they reflect and never mix two (SE-5).
- **Issues, pull requests and commits.** SQLite FTS5 over titles, bodies, comments and commit messages.
- **Query language.** Free text plus `repo:`, `is:open`, `author:`, `path:`, `lang:`, `label:`, `assignee:`. The search screen’s tabs (all, code, issues, pull requests, commits) are one request with per-kind counts.
- **Bounds.** Every query has a deadline and a result cap, and reports when it hit either (SE-1). Indexing is incremental from the outbox, and a differential test checks an incrementally updated index equals a fresh rebuild (SE-3).
- **Access.** Every result is filtered per item at read time.

The command menu’s navigation results use the same index with a prefix-match mode limited to names: repositories, files, issues, pull requests and commands.

## Releases

A release is a tag plus notes, a draft flag and assets. Draft releases and their assets are visible only to members, and assets are always loaded through the release (AD-7). Assets are uploaded through the API or by a pipeline job. An asset shows “Signed” when a detached SSH signature uploaded beside it verifies against a registered signing key. “Write notes from them” is an ask run over the merged pull requests since the previous release.

## Import and forks

- **Import from GitHub** takes a repository URL and a token, and brings code, issues, pull requests, comments and labels. All fetches go through the outbound client with redirects off. Git data is received by Braid’s own fetch client into quarantine and checked like a push. Numbers are assigned by the same allocators as native writes, and original numbers are kept as aliases. Imported archives are treated as untrusted input (WH-5).
- **Forks** are repositories with a parent pointer. A fork starts with references to the parent’s packs in its own `pack_set`, so no bytes are copied, and it serves only objects reachable from its own refs. A fork of a private repository is private and loses access when the forker does. Pull requests from forks are `untrusted` until a maintainer approves the head SHA (D28).

## Audit

Every privileged action writes an audit entry in `meta.db`, in the same transaction as the action, with actor, principal, action, resource, request ID, result and operation time: sign-ins, token and key changes, role changes, settings saves, queue controls, emergency merges, secret writes, session grants and approvals, admin actions. The ref log is the audit trail for git.

`GET /api/v1/admin/audit` requires instance admin access and returns entries in ascending sequence order. Optional filters match `request_id`, `result` (`applied`, `denied`, or `locked_out`), `from` (inclusive) and `before` (exclusive). The time filters and `recorded_at` use decimal Unix microseconds. Send the returned `next_cursor` with the same filters to continue.

The failure that starts a password pause records `locked_out` and the pause deadline against an opaque throttle bucket ID. That ID lasts until the bucket is cleared and never contains the login or address. Requests denied by password prehash limits record anonymous password denials without changing the throttle. Protocol rejections and HTTP edge limits are separate.

`braid admin audit --data PATH` is a local operator command. It prints the same entries as JSON Lines through the audit head observed at open. It reads an existing metadata database without starting the server or initializing storage. The operator must already have filesystem access to the instance database.
