# Data layer

Keep one `createDataLayer` instance per authenticated tab. The shell provides
the stable account ID from the server and disposes the instance on sign-out.
Open the signed-out UI from `sessionExpired()`, without replacing the route.
Sign in with the public generated client, then pass the verified account ID to
`resumeSession`. A `false` result means the old scope was revoked. Discard that
account's mounted UI and build a fresh scope for the newly verified account.

## Route reads and events

Define resources at module scope with `defineResource`. Its loader takes the
generated client, a tuple of string key parts, and an abort signal. Pass the
signal to the GET and unwrap the result with `apiData`. The same definition
and tuple reuse one cache entry. Use `data.useResource(definition, keyAccessor)`
under Solid 2's `<Loading>` boundary. The pinned Solid/router versions use
async `createMemo` and `<Loading>` in place of `createAsync` and `<Suspense>`.
Back navigation shows the cached response immediately and revalidates it in
the background if the route lost its last reader in between.

Register route topics with `data.useTopic(topicAccessor, receive)`. On topic
change or route disposal the old subscription is removed. Event handlers can
call `data.patch` with a pure immutable transformation, or `data.invalidate`.
An invalidation refetches active readers and marks inactive entries stale.
There is no screen polling. `ApiFailure` exposes the response status and
request ID for the route's error boundary.

The root passes a decoded `EventTransport`. It owns SSE parsing and topic
POSTs, serializes topic replacements, and reports a gap if it cannot replay
continuously across a reconnect or topic change. The data layer owns the
connection lifetime, retry timing, tab cursor, and `connectionState()`.
BRA-48 must supply the production transport. Do not use the fixture's wire
format in the app.

## Writes and drafts

Use `data.optimistic` for small reversible edits on loaded resources. Its
update is a pure transformation of the displayed value. Pass a send callback
that rejects on failure (use `apiData` for generated responses). Failure
removes that edit and shows an error toast. Success revalidates from the
server. For ref or queue changes use `createPendingMutation` and display
`pending()` instead. Refresh from the result or a live event after confirmation.
An authenticated fetch reuses its serialized request and idempotency key on
its single replay after sign-in.

Use `data.drafts.subject<Form>(kind, ...subjectParts)` with stable parent and
subject IDs to save on input and restore when reopening the form. Submit a
saved snapshot with `.submit(snapshot, send)`, where `send` rejects unless the
server confirms the write. A successful submission deletes only that
revision. Handle `cleanup: "failed"` as a local storage error, not a rejected
server write. Server persistence of pending review comments remains a
feature concern.
