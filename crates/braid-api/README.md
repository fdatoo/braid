# Route registration

Register each route in `routes!`, which generates `ROUTES` and its dispatcher
from the same declarations. The transport matches the declared
method and path, authenticates the request, and applies the deadline and
streaming body cap. It passes decoded captures, a bounded body
and the verifier's CSRF result to `Route::dispatch`, along with `Services`
containing the concrete `Db` backend. Do not downgrade a
rejected credential to anonymous. Dispatch also checks the buffered size.
`GET`, `HEAD` and `OPTIONS` must be safe. Other methods require verified
CSRF unless the declaration states why it is safe to omit it. An exemption
does not skip authorization.

Loaders are read-only. For `child: comment(pull) = load_comment`, the
wrapper passes the already-loaded pull to `load_comment`. The loader uses
that parent for the storage lookup, returning `Ok(None)` if the child is
absent under it. Return the authorization facts for the same target as the
loaded value. Concealable targets also supply a read action and facts for
their narrowest visibility boundary. Missing and invisible targets use the
same `NotFound` code. The wrapper calls `authz::decide` before giving the
handler the same injected services, an `AuthorizedRequest`, domain values
and the typed body. `AuthorizedRequest` has the actor, server-issued
request ID, socket peer IP and validated request options, not raw HTTP
headers. Domain writes still recheck mutable preconditions at commit.

Give every route a replay fixture with seeded dependencies, valid input and
independently specified authorization facts. The harness walks `ROUTES` and
drives the same dispatcher to completion on `rt-sim` for every actor kind,
including scoped and unscoped PATs. It compares the outcome with the live
decision table. Transport-level status, body and header checks belong in
HTTP adapter tests.

The decoder requires JSON form objects. Derive `deny_unknown_fields` on
form DTOs and use `FormObject<T>` for nested objects so positional arrays
are rejected there too. Declare actual list fields as lists.

## Versioned writes and bounded lists

Declare `precondition: if_match` for a clobbering edit. The HTTP adapter
accepts one strong tag containing the decimal version. Pass the expected
version to the committing domain operation and map its stale version error
to `Conflict`. Do not implement this check with a separate read.

Declare `pagination: cursor` and return `Page<T>` for a list. The handler
gets a bounded window in `metadata.page` and decodes the cursor in the
list's own key order. Construct the result using `PageRequest::finish`.

An authenticated write with an `Idempotency-Key` has an `idempotency_scope`
derived from the actor, registered operation and key. The domain operation
must bind that scope to its canonical input, including the target and
version. It must atomically record any replayable outcome with the write,
conflict on a changed input, and authorize each retry against live state.
There is no response cache at the HTTP edge. An anonymous operation must
establish its own trusted subject before it can replay a result; the peer
IP is not that subject.

## OpenAPI and the TypeScript client

Derive `schemars::JsonSchema` on JSON request and response types. The macro
uses the same `body: json(T)` and `response: U` types for dispatch and schema
generation. Requests describe deserialization and responses describe
serialization. `body: empty` emits no request body.

`auth` describes which credentials callers need. Required credentials are
checked before loading resources. This does not override `authz::decide`
or permit callers to skip live resource checks. The same pagination and
precondition declarations configure the adapter and appear in OpenAPI.

After `pnpm --dir web install --frozen-lockfile`, run `cargo xtask openapi`.
It regenerates `web/src/api/openapi.json` from `ROUTES` and then generates
`web/src/api/schema.ts` from that document. Neither file is hand-edited.
The generator uses a separate TypeScript compiler dependency for its AST
API. It does not change the compiler used to check the web app.
Web code calls `createApiClient()` from `web/src/api/client.ts`. The result
exposes `data`, the typed `error.code` on API failures, and `response`;
`requestId(result)` reads the response header or the error body. Transport
failures such as a refused connection can reject without a response.

`/healthz` checks liveness, not storage readiness.
