use braid_api::credentials;

mod http {
    pub use braid_api::http::{PreparedWebSession, SessionCookies, SessionHeaders};
}

mod identity {
    pub use braid_api::identity::{
        Password, PasswordOutcome, PasswordRequest, PasswordSignInBody, PasswordSignInError,
        Protocol, totp,
    };

    mod hash {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/identity/hash.rs"));
    }
    pub(crate) use hash::{PASSWORD_SALT_BYTES, hash_with_salt};
}

#[path = "../../src/events.rs"]
mod events;
#[path = "../../src/form.rs"]
mod form;
#[path = "../../src/request_meta.rs"]
mod request_meta;
#[path = "../../src/route_macro.rs"]
mod route_macro;
#[path = "../../src/setup/mod.rs"]
mod setup;

use form::FormObject;
use registry::{LoadContext, Services, SessionResponse};
