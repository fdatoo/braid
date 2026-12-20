//! HTTP/1 transport for the Braid API and first-party web app.
//!
//! API requests use origin-form paths under `/api/v1`, plus `GET /healthz`
//! and `GET /readyz`.
//! The verifier sees the socket peer, never a synthesized address from a
//! proxy header. A request with JSON input uses `Content-Type:
//! application/json` and an object body. The transport does not decompress
//! requests.
//!
//! Requests admitted by the HTTP parser get a server-generated `X-Request-ID`.
//! API errors carry that identifier in the [`braid_types::ApiError`] body.
//! A parsed head with more than 64 header fields or 12 KiB of decoded
//! header names and values gets a typed `431 headers_too_large`, before
//! authentication or body processing. Repeated values retained by the parser
//! count individually.
//! Rate-limited requests get a typed `429 rate_limited` and a `Retry-After`
//! delay in seconds from the HTTP limiter.
//! Missing and hidden resources share the same 404 response; a rejected
//! credential produces a distinct 401.
//!
//! All application responses carry the first-party browser security headers.
//! HSTS is enabled by listener wiring for an HTTPS-only ingress, not by
//! interpreting request headers.
//!
//! Malformed heads, EOF or timeout before a full head, and Hyper's hard
//! ceilings (100 header slots and a 16 KiB raw head buffer) are pre-request
//! transport failures. Hyper may send a bare protocol response or close the
//! connection; neither has an API envelope or request ID. Raw padding and
//! framing count against the hard byte ceiling even if the decoded fields
//! would fit the API budget. A disconnect after admission can also prevent
//! delivery of a typed response. Transport logs contain fixed reason labels,
//! not raw request data or parser diagnostics.

mod input;
mod limits;
mod output;
mod password;
mod routes;
mod server;
mod session;
mod web;

pub use password::PasswordOrigin;

#[cfg(test)]
mod tests;

pub use crate::request_meta::{
    DEFAULT_PAGE_SIZE, IdempotencyKey, MAX_CURSOR_BYTES, MAX_IDEMPOTENCY_KEY_BYTES, MAX_PAGE_SIZE,
    Page, PageRequest, Version,
};
pub use limits::{BucketPolicy, RateLimits};
pub use server::{
    AnonymousOnly, BindError, DEFAULT_PORT, DrainOutcome, Server, Verified, Verifier, VerifyRequest,
};
pub use session::{PreparedWebSession, SessionCookies, SessionHeaders};
pub use web::{HashedAsset, WebApp};
