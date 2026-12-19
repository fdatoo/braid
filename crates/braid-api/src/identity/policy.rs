use braid_db::AccountStatus;

/// Entry point at which a credential was presented, determined by the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// The interactive web password form, not generic web or API auth.
    WebPassword,
    /// Git authentication.
    Git,
    /// Git LFS authentication.
    Lfs,
    /// API authentication.
    Api,
    /// Registry authentication.
    Registry,
}

/// Purpose of a presented credential, not whether its secret is valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentedCredential {
    /// An account password.
    Password,
    /// A scoped access token.
    AccessToken,
    /// A browser session credential.
    WebSession,
    /// A WebAuthn assertion.
    Passkey,
}

/// Second-factor context available to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondFactor {
    /// No factor has been enrolled.
    NotEnrolled,
    /// A factor is enrolled but has not been verified.
    Awaiting,
    /// A factor has been verified.
    Verified,
}

/// Whether the caller may attempt password verification at this entry point.
/// No second-factor state widens the password surface. `false` rejects this
/// verifier, not necessarily other authentication methods at that endpoint.
pub fn password_entry(
    protocol: Protocol,
    credential: PresentedCredential,
    _factor: SecondFactor,
) -> bool {
    matches!(
        (protocol, credential),
        (Protocol::WebPassword, PresentedCredential::Password)
    )
}

/// Which sign-in evidence the service verified. This is not a request type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedMethod {
    /// Password only.
    Password,
    /// Password and TOTP.
    Totp,
    /// Password and a recovery code.
    Recovery,
    /// A standalone passkey.
    Passkey,
    /// An OpenID Connect identity.
    Oidc,
    /// A device grant approved by the signed-in account.
    DeviceApproval,
}

/// Account eligibility given the type of verified sign-in evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedSignIn {
    /// No proof or session may be issued.
    Denied,
    /// Password evidence can produce only a pending sign-in.
    Pending,
    /// Eligible for a grant, subject to writer-side preconditions and any
    /// replay prevention required by the particular method.
    Eligible,
}

/// Sign-in never changes account status. The writer must recheck the live
/// account before committing; a snapshot cannot authorize a session grant.
pub fn verified_sign_in(status: Option<AccountStatus>, method: VerifiedMethod) -> VerifiedSignIn {
    match (status, method) {
        (None | Some(AccountStatus::Disabled), _) => VerifiedSignIn::Denied,
        (Some(AccountStatus::Enabled), VerifiedMethod::Password) => VerifiedSignIn::Pending,
        (
            Some(AccountStatus::Enabled),
            VerifiedMethod::Totp
            | VerifiedMethod::Recovery
            | VerifiedMethod::Passkey
            | VerifiedMethod::Oidc
            | VerifiedMethod::DeviceApproval,
        ) => VerifiedSignIn::Eligible,
    }
}
