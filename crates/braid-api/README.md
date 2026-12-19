# Route registration

Register each route in `routes!`, which generates `ROUTES` and its dispatcher
from the same declarations. The transport matches the declared
method and path, authenticates the request, and applies the rate class,
deadline and streaming body cap. It passes decoded captures, a bounded body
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
handler the same injected services, actor, domain values and typed body.
Domain writes still recheck mutable preconditions at commit.

Give every route a replay fixture with seeded dependencies, valid input and
independently specified authorization facts. The harness walks `ROUTES` and
drives the same dispatcher to completion on `rt-sim` for every actor kind,
including scoped and unscoped PATs. It compares the outcome with the live
decision table. Transport-level status, body and header checks belong in
HTTP adapter tests.

## Schema handoff

BRA-30 can attach schema callbacks to the macro's existing `body` and
`response` type positions and enumerate `ROUTES` for the method and path
without instantiating a `Db`.
Use the actual Rust type parameters in those callbacks so JSON decoding,
encoding and schema generation cannot drift to separate type declarations.
The current type-name callbacks are diagnostic, not schema names or a
reflection mechanism. `body: empty` has no request schema. HTTP matching,
credential and CSRF token verification, error rendering and OpenAPI emission
are outside this crate's current implementation. `/healthz` checks liveness,
not storage readiness.
