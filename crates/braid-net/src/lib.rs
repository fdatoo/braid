//! Enforces address policy for outbound HTTP requests.

// D2: the outbound port owns the HTTP client. TLS is checked separately.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod io;
#[cfg(debug_assertions)]
pub mod vite;

pub use io::HyperIo;
