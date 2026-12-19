//! Pure authorization for authenticated actors and live, parent-scoped resources.
//!
//! A role permits an operation first; credential restrictions can only remove
//! that permission. The edge authenticates credentials and loads the facts,
//! and domain operations still enforce invariants such as merge evidence and
//! compare-and-swap at commit.

mod action;
mod decision;
mod resource;

pub use action::Action;
pub use decision::{Decision, decide, visible_result};
pub use resource::*;
