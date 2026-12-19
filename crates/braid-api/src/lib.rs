//! Declares the HTTP API and dispatches matched routes. Transport adapters
//! authenticate the request and apply the route's limits before dispatch.

pub mod credentials;
pub mod identity;
pub mod openapi;
mod registry;
mod route_macro;

pub use registry::{
    Authentication, CsrfPolicy, CsrfProof, LoadContext, Method, ROUTES, RateLimit, Request, Route,
    RouteSpec, Services,
};

#[cfg(doctest)]
#[doc = include_str!("../tests/registrations.md")]
mod registration_checks {}
