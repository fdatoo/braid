use crate::{FormObject, credentials::CredentialKind, identity::Password};
use braid_db::{LoginKey, SetupTokenHash};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de};
use std::{error::Error, fmt};
use zeroize::Zeroizing;

/// A purpose-checked setup token digest, not proof of a current token.
/// Neither the bearer nor its digest can be formatted or serialized.
pub struct SetupToken(pub(super) SetupTokenHash);

impl SetupToken {
    /// Checks the bearer format and retains only its purpose-bound digest.
    pub fn parse(bearer: &str) -> Option<Self> {
        let digest = CredentialKind::SetupToken.digest(bearer)?;
        Some(Self(SetupTokenHash::from_bytes(*digest.as_bytes())))
    }
}

impl<'de> Deserialize<'de> for SetupToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bearer = Zeroizing::new(String::deserialize(deserializer)?);
        Self::parse(&bearer).ok_or_else(|| de::Error::custom("invalid setup token"))
    }
}

/// First-run token validation form. The caller supplies the operator token
/// in the JSON body, never in the URL or in a session cookie.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupTokenBody {
    #[schemars(with = "String")]
    pub(super) token: SetupToken,
}

impl SetupTokenBody {
    /// Validation needs only a short, single-field JSON object.
    pub const MAX_BODY_BYTES: usize = 512;
}

/// Exact first-admin form. The token, username and password are required
/// strings. Email is an optional string, omitted when absent.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupClaimBody {
    #[schemars(with = "String")]
    pub(super) token: SetupToken,
    #[schemars(with = "String")]
    pub(super) username: LoginKey,
    #[schemars(with = "String")]
    #[serde(default)]
    pub(super) email: Option<LoginKey>,
    #[schemars(with = "String")]
    pub(super) password: Password,
}

impl SetupClaimBody {
    /// Limit to enforce while reading the form, before buffering it.
    pub const MAX_BODY_BYTES: usize = 10 * 1024;

    /// Reads a single JSON object. Errors never echo submitted data.
    pub fn parse_json(bytes: &[u8]) -> Result<Self, InvalidSetupBody> {
        if bytes.len() > Self::MAX_BODY_BYTES {
            return Err(InvalidSetupBody);
        }
        serde_json::from_slice(bytes).map_err(|_| InvalidSetupBody)
    }

    /// Submitted token for the setup action's resource loader. Its format
    /// alone does not authorize access.
    pub fn token(&self) -> &SetupToken {
        &self.token
    }
}

impl<'de> Deserialize<'de> for SetupClaimBody {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            token: SetupToken,
            username: String,
            #[serde(default, deserialize_with = "optional_email")]
            email: Option<LoginKey>,
            password: Password,
        }

        let FormObject(Fields {
            token,
            username,
            email,
            password,
        }) = FormObject::deserialize(deserializer)?;
        let username = LoginKey::new(&username)
            .filter(|name| valid_username(name.as_str()))
            .ok_or_else(|| de::Error::custom("invalid username"))?;
        Ok(Self {
            token,
            username,
            email,
            password,
        })
    }
}

fn valid_username(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn optional_email<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<LoginKey>, D::Error> {
    let email = String::deserialize(deserializer)?;
    LoginKey::new(&email)
        .filter(|email| valid_email(email.as_str()))
        .map(Some)
        .ok_or_else(|| de::Error::custom("invalid email"))
}

fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    // Support unquoted ASCII mailboxes, including local domains on a
    // self-hosted instance. Validation does not confirm ownership.
    local.len() <= 64
        && local.split('.').all(|atom| {
            !atom.is_empty()
                && atom.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&byte)
                })
        })
        && domain.split('.').all(|label| {
            label.len() <= 63
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

/// A malformed or oversized first-admin form. Contains no request data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidSetupBody;

impl fmt::Display for InvalidSetupBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid setup claim body")
    }
}

impl Error for InvalidSetupBody {}
