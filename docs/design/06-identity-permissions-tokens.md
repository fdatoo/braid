# Identity, permissions and tokens

Every request, git command and background effect carries an `Actor`, and every permission decision is one call to `authz::decide(actor, action, resource)`, which is default deny.

## People, owners and roles

An instance is one workspace. Repositories belong to an owner, which is a user or an organization. Organizations are minimal: a name and members who are `owner` or `member`. There are no teams in 1.0 (D22).

| Role | Scope | Can |
| --- | --- | --- |
| Instance admin | Instance | Manage users, runners, agents’ API keys and instance settings. Use the emergency merge. |
| Maintainer | Repository | Everything a member can, plus save settings, manage access and secrets, jump or pause the queue, dismiss reviews, approve runs for untrusted changes, mark landed changes read, release environments. |
| Member | Repository | Push to branches the branch rules allow, open and review pull requests, manage issues, start sessions, enable auto-merge. |
| Reader | Repository | Read code, issues and pull requests. Comment if the repository allows it. |
| Anonymous | Public repositories | Read and clone, only if the instance allows anonymous access. It is off by default (OP-1). |

A repository’s baseline (“everyone signed in can read”) is a setting stored in the database, not in the repo.

## Actors

```rust
enum Actor {
  User    { user },
  Token   { user, token, scopes },
  Session { session, agent, principal: user, grants },
  Reviewer { session, agent, repo },   // review session started by Braid
  Job     { job, trust_tier, repo, permissions },
  DeployKey { key, repo, write: bool },
  Braid   { component },   // queue, restack, gc, settings
  Anonymous,
}
```

The decision is always the intersection of what the principal’s role allows, what the credential’s scopes allow, and what the context grants (a session’s branch scope, a job’s declared permissions). Nothing an actor holds can exceed its principal (WA-15, CI-12). Effects caused by an event run as the actor who caused it, so a merge’s side effects run as the merger (MQ-14).

## The decision table

`braid-authz` defines a closed `Action` enum (about 120 variants, for example `RefUpdate`, `PullApprove`, `QueueJump`, `SessionStart`, `SecretWrite`) and one table from `(role, action)` to allow or deny. Scopes and grants then narrow it. Three build-time checks keep it honest:

- Every HTTP route is declared through one macro that requires an `Action` and a resource loader. A route without them does not compile (CI-11, WA-3).
- Every git and LFS verb maps to an `Action` in one match with no wildcard arm.
- A table test asserts every cell of `(actor kind x role x scope x action)` against a reference model, and replays every route with every token scope over every transport (WA-2).

Aggregate views (inbox, search, feeds, the pull request list across repositories, fork lists) filter each item through `authz::decide` at read time (WA-14, AD-1).

## Sign-in

| Method | Details |
| --- | --- |
| Password | Argon2id. Five failed passwords for a normalized login and source address pair pause that pair for 15 minutes. Unknown logins get the same failure response and pause. Separate bounded prehash limits apply per source address, and distributed attempts are throttled per account (D47). A password never authenticates git, LFS or the API (WA-4). |
| Two-factor | TOTP with single-use steps, and recovery codes. “Trust this browser for 30 days” is a separate device cookie. |
| Passkeys | WebAuthn, usable as the only factor. |
| Identity provider | OpenID Connect only. Discovery and token calls go through the filtered outbound client. Signing in never changes an account’s enabled state (AD-6). |
| Device approval | The CLI and attached agents show a code, and the person approves it at `/login/device` after seeing client, device, address and requested scopes. |
| Invites | Sign-up is closed by default. Admins issue single-use invite links. |

Web sessions last 30 days, are bound to a cookie with `HttpOnly`, `Secure` and `SameSite=Lax`, and are listed and revocable under account security. Local HTTP uses a separate cookie on the loopback listener. State-changing routes authenticated by a session require a CSRF token. First-run setup has no existing session and instead requires the operator token in its JSON body. Request bodies are parsed into exact types, so a scalar field rejects an array (WA-7).

`POST /api/v1/auth/sign-in/password` accepts an exact `login` and `password` JSON object, capped at 8192 bytes. An account without TOTP signs in in one call. Otherwise the response issues a separate `__Host-braid_pending_password` cookie for at most five minutes, with `HttpOnly`, `Secure` and `SameSite=Strict`. `POST /api/v1/auth/sign-in/password/complete` takes a `method` (`totp` or `recovery_code`) and `code`. It reads the continuation only from that cookie. Neither endpoint treats an existing web-session cookie as authentication.

Both endpoints require one `Origin` matching the trusted startup origin and accept only JSON. This is their protection against cross-origin sign-in before a session CSRF token exists. Local HTTP supports password-only sign-in at the advertised loopback origin, using the same development session cookie as setup. Second-factor sign-in requires HTTPS and never issues a continuation cookie over local HTTP. The completion writer rechecks the pending credential, peer address, deadline, account status and authentication version, pair pause, and any factor. It spends the continuation and factor in the same commit that grants the web session. Only a successful grant sends the session cookie and CSRF header.

New sessions record a display-only device description and the address verified by the sign-in edge. Existing sessions without this metadata show it as unknown. Successful use updates the recorded activity at most once every five minutes without extending expiry. Revoking other sessions checks the current session in the writer and leaves it in place.

The browser lists its own sessions at `GET /api/v1/account/sessions`. The list includes the current-session flag but no credential material. `DELETE /api/v1/account/sessions/{id}` revokes an owned session, and `POST /api/v1/account/sessions/revoke-others` keeps the current one. `POST /api/v1/auth/sign-out` revokes the current session before clearing its cookie. These operations require a live browser cookie, not an access token. A missing, expired or revoked cookie, or one for a disabled account, returns a typed 401 without a redirect or a cookie change.

After reload the browser can obtain the current session's proof from the `X-CSRF-Token` response header of `GET /api/v1/auth/csrf`. This call does not reissue the cookie. The browser sends that proof in `X-CSRF-Token` for session mutations. Responses from these routes are private and are not stored by caches.

On HTTPS, `POST /api/v1/account/totp/start` takes no body and returns `draft_id`, `manual_key` and `qr_image_url`. The QR is a local image data URL, not markup to insert into the page. A draft lasts at most five minutes, belongs to the current session and is replaced by another start from that session. It is not persisted across restarts.

`POST /api/v1/account/totp/confirm` takes `draft_id` and a six-digit string `code` for the current 30-second step. A matching, well-formed submission spends the draft even if the code is wrong. The writer rechecks the live account, exact session and proof deadlines, and commits the encrypted seed, spent confirmation step and ten recovery hashes together. Only the successful confirmation returns `recovery_codes`. A stale draft, rejected code or conflicting enrollment returns 409. An unavailable result can leave the commit outcome unknown; neither an unavailable result nor a retry can reveal the codes. Existing enrollment cannot be replaced through these routes.

Both calls require the configured HTTPS origin and CSRF proof for the exact live browser session. They reject query parameters, return no new cookie, and use `Cache-Control: no-store`. The routes are not available on loopback HTTP, where password continuation cannot accept a second factor.

Passkeys are discoverable and require user verification at registration and
sign-in. Braid requests and accepts only none attestation. The RP ID is the
configured public URL's domain and the origin matches its scheme, host and
effective port exactly. Registration is bound to the current web session.
Sign-in starts before account lookup and binds the ceremony to the browser
with a separate, same-site `HttpOnly` cookie. Both challenges expire after
two minutes. The writer rechecks the account and challenge deadlines,
consumes an assertion and records its credential update in the same
transaction that grants the session (AD-5). A disabled account never gains
a session (AD-6). A non-increasing counter is denied and audited unless both
counts are zero, which represents credentials without a counter.

[Passki](https://docs.rs/passki/0.5.1/passki/struct.Passki.html) verifies
the WebAuthn responses. Braid builds its options and supplies the library's
serializable server state from the shared credential minter. The verifier
does not call the library's random challenge generators or enable
certificate trust checks, which read the wall clock. Schema 3 preserves
the original opaque rows separately and copies only identifiers and version
fences into the new credential table. The old schemas had no WebAuthn
issuer or defined verifier encoding, so no legacy passkeys are activated.

## Credentials

| Credential | Format and lifetime | Scope |
| --- | --- | --- |
| Access token | `brd_pat_` plus 256 random bits. Stored as a hash. Optional expiry. | A set of scopes such as `repo:read`, `repo:write`, `queue`, `sessions:start`, `sessions:attach`, `inbox:read`, `checks:write`, `admin`. Optionally limited to named repositories. |
| SSH key | Ed25519 or ECDSA. RSA below 3072 bits is refused. | Git only. Marked for auth, signing or both. |
| Deploy key | SSH key bound to one repository | Read, or read and write. |
| Session credential | Minted when a session starts, dies when it ends | The session’s grants: repository, branch scope, push rule. |
| Job token | Minted per job, a lease | Policy allowlist, intersected with the job’s declared permissions and the trigger’s trust tier. |
| Runner credential | Issued at registration, rotatable | Runner protocol only. |
| LFS and download tokens | Seconds to minutes, one object and one verb | Re-checked against live permissions on use. |

Every credential type has a purpose tag checked on use, at least 128 bits of entropy, a row the owner can see and revoke, and constant-time comparison (WA-6, RS-1). Secrets are write-only everywhere: the API reports that a secret is set and never returns it (WH-6).

## Commit identity and signing

Braid verifies SSH signatures on commits against registered signing keys and shows “Verified”. GPG signatures are shown as unverified in 1.0 (D24).

Braid holds an instance signing key in its keyring. It signs every commit Braid itself creates: web edits, squash and rebase commits made by the queue, restacks and reverts. For pushes by sessions, Braid records a signed attestation in the ref log entry (repository, ref, old and new OID, session, principal). The UI line “Signed by Braid for session s-2291” reads that attestation. A branch rule that requires signed commits accepts a verified user signature, a Braid signature or a Braid attestation.

Web commits use the account’s commit email, which defaults to a no-reply address of the form `name@users.<instance host>`.
