//! Declares the HTTP API and dispatches matched routes. Transport adapters
//! authenticate the request and apply the route's limits before dispatch.

pub mod credentials;
/// Wire types and authorized handlers for the browser event routes.
mod events;
mod form;
pub mod http;
pub mod identity;
pub mod openapi;
mod registry;
mod request_meta;
mod route_macro;
pub mod setup;

pub use form::FormObject;
pub use registry::password_routes::PasswordStarter;
pub use registry::{
    AuditEntryView, Authentication, CsrfPolicy, CsrfProof, LoadContext, Method, ROUTES, RateLimit,
    ReadinessProbe, Request, Route, RouteResponse, RouteSpec, Services, SessionResponse,
};
pub use request_meta::{
    AuthorizedRequest, IdempotencyKey, IdempotencyScope, Page, PageRequest, RequestMetadata,
    RetryActor, Version,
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
