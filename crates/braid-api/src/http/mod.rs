//! HTTP/1 transport for the Braid API.
//!
//! Wire requests use origin-form paths under `/api/v1`, plus `GET /healthz`.
//! The verifier sees the socket peer, never a synthesized address from a
//! proxy header. A request with JSON input uses `Content-Type:
//! application/json` and an object body. The transport does not decompress
//! requests.
//!
//! Every parsed API request has a server-generated `X-Request-ID`. Errors
//! have the same identifier in the typed [`braid_types::ApiError`] body. HTTP
//! framing errors before routing are handled at the protocol boundary and
//! have no request ID. Missing and hidden resources share the same 404
//! response; a rejected credential produces a distinct 401.

mod input;
mod io;
mod output;
mod routes;
mod server;

#[cfg(test)]
mod tests;

pub use crate::request_meta::{
    DEFAULT_PAGE_SIZE, IdempotencyKey, MAX_CURSOR_BYTES, MAX_IDEMPOTENCY_KEY_BYTES, MAX_PAGE_SIZE,
    Page, PageRequest, Version,
};
pub use server::{AnonymousOnly, DEFAULT_PORT, Server, Verified, Verifier, VerifyRequest};
