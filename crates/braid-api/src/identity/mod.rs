//! Interactive password sign-in. This first step never authenticates a caller.

mod hash;
mod limits;
mod policy;
mod shell;
mod wire;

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
