//! Declares the HTTP API and dispatches matched routes. Transport adapters
//! authenticate the request and apply the route's limits before dispatch.

pub mod credentials;
pub mod identity;
pub mod openapi;
mod registry;
mod route_macro;

pub mod http;

pub use registry::{
    Authentication, CsrfPolicy, CsrfProof, LoadContext, Method, ROUTES, RateLimit, Request, Route,
    RouteSpec, Services,
};

#[cfg(doctest)]
#[doc = include_str!("../tests/registrations.md")]
mod registration_checks {}

#[cfg(test)]
fn simulation_seeds() -> Vec<u64> {
    match std::env::var("BRAID_SEED") {
        Ok(seed) => vec![seed.parse().expect("BRAID_SEED must be a u64")],
        Err(std::env::VarError::NotPresent) => vec![0, 1, 42],
        Err(error) => panic!("invalid BRAID_SEED: {error}"),
    }
}
