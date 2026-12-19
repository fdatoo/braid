//! Interactive sign-in primitives. Verification here never grants access.

mod hash;
mod limits;
mod policy;
mod shell;
mod wire;

pub mod totp;

pub use hash::hash_password;
pub use policy::{
    PresentedCredential, Protocol, SecondFactor, VerifiedMethod, VerifiedSignIn, password_entry,
    verified_sign_in,
};
pub use shell::{
    PasswordContinuation, PasswordOutcome, PasswordRequest, PasswordSignIn, PasswordSignInError,
    PasswordVerification, PasswordVerifier,
};
pub use wire::{InvalidSignInBody, Password, PasswordSignInBody};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod workload;
