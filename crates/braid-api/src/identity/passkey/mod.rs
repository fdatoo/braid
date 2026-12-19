//! WebAuthn ceremonies use the configured public URL, never request headers.

use braid_db::PasskeyId;
use braid_types::UserId;
use passki::{
    AttestationType, AuthenticationState, ClientData, Passki, PasskiError, RegistrationState,
    StoredPasskey, UserInfo, UserVerificationRequirement,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt};
use url::{Host, Url};

pub use passki::{AuthenticationCredential, RegistrationCredential};

mod service;

pub use service::{AuthenticationStarted, PasskeyError, PasskeyService, PasskeySession};

#[cfg(test)]
mod tests;

const TTL_SECONDS: u64 = 120;
const MAX_CREDENTIAL_ID: usize = 1023;
const MAX_CLIENT_DATA: usize = 4096;
const MAX_AUTHENTICATOR_DATA: usize = 16 * 1024;
// ES256, EdDSA, RS256. ES256 is supported by all passkey-class authenticators;
// include RS256 for Windows Hello and EdDSA for keys that prefer it.
const ALGORITHMS: [i32; 3] = [-7, -257, -8];

// Deterministic WebAuthn verifier for the instance's one public origin.
struct PasskeyRelyingParty(Passki);

/// The configured public URL does not identify a supported WebAuthn origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidPublicUrl;

impl fmt::Display for InvalidPublicUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebAuthn requires an HTTPS public URL with a domain host, or HTTP localhost")
    }
}

impl std::error::Error for InvalidPublicUrl {}

impl PasskeyRelyingParty {
    /// Derives the RP ID from the domain and the allowed origin from the
    /// scheme, host and effective port. The deployment's path is not part of
    /// its origin. Plain HTTP is allowed only for local development.
    fn from_public_url(public_url: &str) -> Result<Self, InvalidPublicUrl> {
        let url = Url::parse(public_url).map_err(|_| InvalidPublicUrl)?;
        let Some(Host::Domain(host)) = url.host() else {
            return Err(InvalidPublicUrl);
        };
        if !matches!((url.scheme(), host), ("https", _) | ("http", "localhost"))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(InvalidPublicUrl);
        }
        Ok(Self(Passki::new(
            host,
            &[url.origin().ascii_serialization()],
            "Braid",
        )))
    }

    fn registration_options(
        &self,
        challenge: &[u8],
        user: UserId,
        username: &str,
        existing: &[PasskeyId],
    ) -> Value {
        let params = ALGORITHMS.map(|alg| json!({ "type": "public-key", "alg": alg }));
        let exclude: Vec<_> = existing
            .iter()
            .map(|id| json!({ "type": "public-key", "id": Passki::base64_encode(id.as_bytes()) }))
            .collect();
        json!({ "publicKey": {
            "rp": { "id": self.0.rp_id, "name": self.0.rp_name },
            "user": user_info(user, username),
            "challenge": Passki::base64_encode(challenge),
            "timeout": TTL_SECONDS * 1000,
            "attestation": "none",
            "authenticatorSelection": {
                "residentKey": "required",
                "requireResidentKey": true,
                "userVerification": "required"
            },
            "pubKeyCredParams": params,
            "excludeCredentials": exclude
        } })
    }

    fn authentication_options(&self, challenge: &[u8]) -> Value {
        json!({ "publicKey": {
            "rpId": self.0.rp_id,
            "challenge": Passki::base64_encode(challenge),
            "timeout": TTL_SECONDS * 1000,
            "userVerification": "required",
            "allowCredentials": []
        } })
    }

    fn verify_registration(
        &self,
        challenge: &[u8],
        user: UserId,
        username: &str,
        response: &RegistrationCredential,
    ) -> Result<StoredPasskey, CeremonyError> {
        credential_id(&response.raw_id)?;
        self.check_client_data(&response.response.client_data_json)?;
        check_none_attestation(&response.response.attestation_object)?;

        // Passki's documented server-state types deserialize from JSON. Its
        // start methods always draw OS randomness, so build the state from the
        // challenge supplied by our credential service.
        let state: RegistrationState = serde_json::from_value(json!({
            "challenge": challenge,
            "user": user_info(user, username),
            "user_verification": UserVerificationRequirement::Required,
        }))
        .map_err(|_| CeremonyError::InvalidState)?;
        let mut key = self.0.finish_passkey_registration(response, &state)?;
        if key.attestation_type != AttestationType::None || !ALGORITHMS.contains(&key.algorithm) {
            return Err(CeremonyError::Rejected);
        }
        // None attestation establishes no manufacturer or model identity.
        key.aaguid = [0; 16];
        Ok(key)
    }

    fn verify_authentication(
        &self,
        challenge: &[u8],
        user: UserId,
        response: &AuthenticationCredential,
        stored: &StoredPasskey,
    ) -> Result<StoredPasskey, CeremonyError> {
        let (owner, id) = assertion_identity(response)?;
        if owner != user || id.as_bytes() != stored.credential_id {
            return Err(CeremonyError::Rejected);
        }
        self.check_client_data(&response.response.client_data_json)?;
        if response.response.authenticator_data.len() > MAX_AUTHENTICATOR_DATA
            || response.response.signature.len() > 1400
        {
            return Err(CeremonyError::Rejected);
        }
        let state: AuthenticationState = serde_json::from_value(json!({
            "challenge": challenge,
            "allowed_credentials": [],
            "user_verification": UserVerificationRequirement::Required,
        }))
        .map_err(|_| CeremonyError::InvalidState)?;
        let result = self
            .0
            .finish_passkey_authentication(response, &state, stored)?;
        if result.be != stored.be {
            return Err(CeremonyError::Rejected);
        }
        let mut updated = stored.clone();
        updated.counter = result.counter;
        updated.bs = result.bs;
        Ok(updated)
    }

    fn check_client_data(&self, encoded: &str) -> Result<(), CeremonyError> {
        if encoded.len() > MAX_CLIENT_DATA {
            return Err(CeremonyError::Rejected);
        }
        // Passki checks the caller origin and rejects cross-origin frames.
        // Require a matching top origin even if the cross-origin flag is unset.
        let data = ClientData::from_base64(encoded)?;
        if data
            .top_origin
            .is_some_and(|top| !self.0.rp_origins.contains(&top))
        {
            return Err(CeremonyError::Rejected);
        }
        Ok(())
    }
}

fn user_info(user: UserId, username: &str) -> UserInfo {
    UserInfo {
        id: Passki::base64_encode(user.as_bytes()),
        name: username.to_owned(),
        display_name: username.to_owned(),
    }
}

fn credential_id(encoded: &str) -> Result<PasskeyId, CeremonyError> {
    if encoded.len() > (MAX_CREDENTIAL_ID * 4).div_ceil(3) {
        return Err(CeremonyError::Rejected);
    }
    let id = Passki::base64_decode(encoded)?;
    if id.is_empty() || id.len() > MAX_CREDENTIAL_ID {
        return Err(CeremonyError::Rejected);
    }
    Ok(PasskeyId::from_bytes(id))
}

fn assertion_identity(
    response: &AuthenticationCredential,
) -> Result<(UserId, PasskeyId), CeremonyError> {
    let handle = response
        .response
        .user_handle
        .as_deref()
        .filter(|handle| handle.len() == 22)
        .ok_or(CeremonyError::Rejected)?;
    let user = Passki::base64_decode(handle)?
        .try_into()
        .ok()
        .and_then(|bytes| UserId::from_bytes(bytes).ok())
        .ok_or(CeremonyError::Rejected)?;
    Ok((user, credential_id(&response.raw_id)?))
}

fn check_none_attestation(encoded: &str) -> Result<(), CeremonyError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct AttestationProfile {
        fmt: Format,
        att_stmt: BTreeMap<String, serde::de::IgnoredAny>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Format {
        None,
    }

    // Gate on the advertised format before calling the verifier. Braid does
    // not accept vendor or self-attestation or enter a certificate trust path.
    if encoded.len() > MAX_AUTHENTICATOR_DATA {
        return Err(CeremonyError::Rejected);
    }
    let bytes = Passki::base64_decode(encoded)?;
    let mut input = bytes.as_slice();
    let AttestationProfile {
        fmt: Format::None,
        att_stmt,
    } = ciborium::from_reader(&mut input).map_err(|_| CeremonyError::Rejected)?;
    if !att_stmt.is_empty() || !input.is_empty() {
        return Err(CeremonyError::Rejected);
    }
    Ok(())
}

#[derive(Debug)]
enum CeremonyError {
    Rejected,
    CounterRegression,
    InvalidState,
}

impl From<PasskiError> for CeremonyError {
    fn from(error: PasskiError) -> Self {
        match error {
            PasskiError::CounterRegression => Self::CounterRegression,
            _ => Self::Rejected,
        }
    }
}
