# Self-hosting and operations

Installing Braid is one binary and one data directory: `braid serve --data ./var`. Everything an operator needs is a subcommand of the same binary.

## Layout and configuration

```
var/
  braid.toml        instance config: URLs, ports, TLS, SMTP, OIDC, limits
  keys/             instance signing key, secret-encryption key, SSH host keys
  db/               meta.db, stream.db, search.db
  blobs/            content-addressed store (packs, LFS, artifacts, caches, attachments)
  quarantine/       incoming packs and uploads
  snapshots/        runner cache, when a runner is local
  backups/          default target for `braid backup`
```

Secure defaults ship in every distribution, and the container image is tested with its defaults, not only the binary (WH-10): sign-up closed, anonymous access off, proxy headers untrusted, outbound requests to private addresses refused, hosted agents’ network off.

### HTTP rate limits

The `[http_rate_limits]` section in `braid.toml` is optional. Each bucket starts full, spends one token per request and refills continuously. The defaults are:

| Table under `http_rate_limits` | `burst` | `per_minute` |
| --- | ---: | ---: |
| `anonymous` (ordinary unauthenticated traffic) | 12 | 60 |
| `health` (probes) | 60 | 600 |
| `read` (authenticated reads) | 120 | 1200 |
| `standard` (other authenticated operations) | 30 | 120 |
| `setup` | 4 | 8 |
| `sign_in` | 6 | 12 |

For example, this changes only the burst for authenticated reads:

```toml
[http_rate_limits.read]
burst = 180
```

`burst` and `per_minute` must be positive 32-bit integers. `http_rate_limits.max_keys_per_pool` defaults to 4096 and accepts integers from 1 to 65535. Each class has its own key pool, with separate pools wherever the same class can track both addresses and authenticated actors. Once a pool is full, new keys receive 429 until a bucket refills completely and can be reused without resetting an active limit. Existing keys continue to use their own buckets.

Anonymous traffic is keyed by the TCP peer IP, not by the source port, `Forwarded` or `X-Forwarded-For`. Traffic from a reverse proxy shares its address bucket. Setup and sign-in always spend that address budget for their class; the password verifier has separate limits. Buckets are local to the listener and clear on restart. There is no distributed quota.

### Listener lifecycle

`braid serve` takes exclusive ownership of the data directory before key
provisioning or database startup. An upgrade plan refuses to inspect a running
instance. SIGTERM stops accepts, finishes open event streams so browsers can
reconnect, and gives accepted connections up to three seconds to finish.
After HTTP drains, the server waits for admitted setup hashing and password
verification and accounting before closing storage and releasing ownership.

By default the listener binds to `127.0.0.1`, advertises
`http://127.0.0.1:<http_port>/setup`, and uses a separate browser session
cookie for local HTTP. Password-only sign-in uses that same cookie and
requires the advertised loopback origin. Second-factor sign-in requires
HTTPS. Keep local HTTP on loopback and do not proxy it.
For a deployment behind an HTTPS reverse proxy, configure the public origin
explicitly in `braid.toml`:

```toml
https_ingress = true
setup_origin = "https://forge.example"
```

`setup_origin` is required in this mode and takes an HTTPS origin, with an
optional port but no path, query, fragment, or credentials. It supplies the
startup setup link and the password sign-in origin, not the instance URL
saved in step 2. Release builds then bind to all IPv4 interfaces by default.
For a proxy on the same host, set `http_loopback_only = true` to bind only
to `127.0.0.1`. Otherwise restrict listener access to the proxy. Braid
sends secure browser session cookies and a one-year HSTS policy on responses.
This does not enable TLS on the listener. Braid ignores forwarded host,
protocol and peer headers, and it does not use the request's `Host` to build
the setup URL. Configuring `tls_cert` and `tls_key` fails startup rather than
silently serving plaintext.

## First-run setup

`/setup` is reachable only while no account exists. After binding and before
serving, an unclaimed startup rotates the setup token and prints the URL and
fresh token on separate lines to operator stdout. The URL does not contain
the token. Structured server logs go to stderr and never contain it. Treat
stdout as a secret-bearing stream: keep it out of shared log collection and
discard it in smoke tests that do not need to claim the instance. Only a hash
is stored, so an operator who loses the token must restart the unclaimed
instance.

`POST /api/v1/setup/validate` checks the token in a JSON body without
consuming it. `POST /api/v1/setup/claim` requires the token and account
details in a JSON body. A claim consumes the token and creates the admin
account and signed-in session in one transaction, then returns the session
cookie and CSRF proof (D48). These two operations require no prior browser
session and share a peer rate limit. After the claim, they return the same
404 as unknown routes, even for malformed or oversized bodies. The four
steps on the canvas map to:

1. **Admin account.** Creates the first user as instance admin.
2. **Instance URL.** Completed in authenticated admin settings after the claim. The public URL, the SSH host and port, and the optional content origin. Braid checks that it can reach itself at those names.
3. **Runners.** “On this machine” probes for `runsc`, free disk and the capability network isolation needs, and shows each result with a fix link. “On other machines” issues a registration token for `braid runner register`. “Skip” leaves pipelines, the queue and sessions waiting, while review and issues work.
4. **Agents.** Pick hosted agents and enter their API keys as instance secrets, or skip.

### Saving instance addresses

An instance admin uses `GET` and `PUT /api/v1/admin/settings` with a live
browser session. `PUT` also requires CSRF proof and the version from `GET`
as a strong `If-Match` tag. Before the first save, the version is `"0"`.
The save replaces all address fields. Omit `content_origin` or send `null`
to select the sandboxed same-origin fallback (D20).

The public URL and content origin accept HTTPS, or HTTP for loopback
development. They take an origin without credentials, a path, a query, or
a fragment. A separate content origin must use a different hostname. The
SSH host is a DNS name or IP address, with the port in its own field.

The saved addresses survive restart. The API reports `not_configured`
before a save and `not_checked` after it. This slice skips steps 3 and 4:
runners and agents stay `waiting`, including after restart. Saving network
addresses does not mark provisioning complete or enable dependent workloads.

Reachability needs a separate instance probe port. Its production adapter
must use `braid-net::Outbound` policy for HTTP and HTTPS: resolve, check and
pin the address, enforce a deadline, follow no redirects, and verify that
the response is from this instance. SSH needs the same checked-address
boundary and verification of this instance's host key. For self-hosted
private destinations, use an explicit operator allow-list, not a bypass for
addresses supplied to settings. Write any future probe result only if it
still refers to the current settings version.

## Upgrades

M0 is the first baseline. No earlier Braid binary has shipped. Schema version 1
is the first supported bootstrap with the recovery protocol. Databases made by
pre-migration development builds are unsupported, even if they recorded version
1. Start with a fresh data directory rather than upgrading one of those snapshots.
Migration 1 records a fixed Braid lineage in SQLite's `application_id`. Startup
and upgrade planning check it without changing the database. It does not change
with later schema versions.

- **Any supported version upgrades straight to the latest** (UP-3). Migrations are ordered, each checks its own preconditions, and all complete before the new code serves a request. There are no background migrations that later code assumes have finished.
- **An upgrade either completes or leaves the old version runnable** (UP-1). On start, a newer binary snapshots the three database files, verifies the snapshot opens, runs migrations, and on any failure restores the snapshot and exits with the reason. Blobs are immutable and are never migrated in place.
- **Migrations are tested on old data** (UP-2). Workspace tests populate a [fixture for each supported schema version](../../tests/fixtures/schema/README.md) using only that schema's constraints, then check that real migrations preserve the meaning of the generated rows. The matrix starts at version 1, before the first release.
- **The upgrade states its cost first** (UP-4). `braid upgrade --plan` lists migrations and a time estimate from row counts.
- **Storage format changes hold writes, validate by diff and can be reversed** (RP-3).

## Backup and restore

`braid backup` takes a consistent snapshot of `meta.db` and `stream.db` through SQLite’s backup API, then copies every blob the snapshot references that the backup target lacks. Because packs are immutable and durable before any ref points at them, the pair is always restorable. `search.db`, caches and snapshots are not backed up. They rebuild.

A backup counts only once it has been restored (RP-9). `braid backup verify` restores into a scratch directory, opens it, runs a full connectivity check on every repository and compares refs and object counts with the source. It runs after every scheduled backup, and a failed backup or a failed verify raises an admin inbox item and, if configured, an email. CI runs the same drill.

## Export and import

`braid instance export` writes a versioned, documented archive of everything: repositories as bare git, plus issues, pull requests, reviews, comments, policy, users and settings as JSON lines. `braid instance import` reads it into a fresh instance. A round-trip test exports, imports, exports again and diffs (UP-5). This is also the supported way to move between database backends.

## Observability

- **Logs** are structured JSON with request IDs, actor and action. Secrets and tokens are typed so that they cannot be formatted into a log.
- **Metrics** are exposed in Prometheus format on a separate, off-by-default listener: request latency by route, writer queue depth and commit time, pack and cache sizes against quota, queue wait and wasted runner time, lease expiries, outbound refusals, webhook health.
- **Health.** `/healthz` for liveness and `/readyz` for readiness, which checks the writer, the blob store and migration state.
- **Admin view.** Runners and their slots, background jobs, quotas, the audit log and feature flags are available through `braid admin` and the API. The canvas has no admin artboards, so 1.0 exposes these through the CLI, and the runner and secret links in repository settings open simple list pages built from existing components.

Run `braid admin flags list --data PATH` to see each declared flag's effective
state, default, owner, removal milestone and override version. To change one,
run `braid admin flags set NAME on|off --data PATH`. Both commands require a
stopped instance with a current database. They do not initialize or upgrade
storage. A set records a settings-component audit entry and an outbox event
with the committed override. `queue` defaults to off and has no consumer in M0.

## Runners

`braid runner register --server <url> --token <t>` exchanges a registration token for a runner credential. Runners report engine and version, slots, labels and free disk. A runner that stops renewing is marked offline, its leases expire and its work is redispatched. Removing a runner revokes its credential at once.

## Deleting, archiving and transferring

- **Delete repository** requires typing the full name. It stops the repository’s sessions and removes its queue entries first, then marks the repository deleted in one transaction, which makes it invisible at once. Blobs it alone owns are collected by the normal two-phase GC. The confirmation dialog’s counts come from one summary call.
- **Archive** makes a repository read-only through a single check in `authz`.
- **Transfer and rename** leave redirects. Transfers redirect permanently, and username changes redirect for 90 days.
