use braid_db::LoginKey;
use schemars::JsonSchema;
use serde::de::{self, MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer};
use std::{error::Error, fmt};
use zeroize::Zeroizing;

/// Exact request body for the interactive password form. It never accepts a
/// source address, MFA state, redirect or any other client-supplied fields.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PasswordSignInBody {
    #[schemars(with = "String")]
    pub(super) login: LoginKey,
    #[schemars(with = "String", length(min = 1, max = 1024))]
    pub(super) password: Password,
}

impl PasswordSignInBody {
    /// Maximum encoded request size. Enforce this while reading the HTTP body,
    /// before buffering it or calling [`Self::parse_json`].
    pub const MAX_BODY_BYTES: usize = 8 * 1024;

    /// Reads one JSON object with exactly `login` and `password` strings.
    /// Duplicate members are rejected before they can collapse into a map.
    /// Parse errors never echo request data.
    pub fn parse_json(bytes: &[u8]) -> Result<Self, InvalidSignInBody> {
        if bytes.len() > Self::MAX_BODY_BYTES {
            return Err(InvalidSignInBody);
        }
        serde_json::from_slice(bytes).map_err(|_| InvalidSignInBody)
    }
}

impl<'de> Deserialize<'de> for PasswordSignInBody {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            login: String,
            password: Password,
        }

        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = PasswordSignInBody;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a password sign-in object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                let Fields { login, password } =
                    Fields::deserialize(MapAccessDeserializer::new(map))?;
                let login =
                    LoginKey::new(&login).ok_or_else(|| de::Error::custom("invalid login"))?;
                Ok(PasswordSignInBody { login, password })
            }
        }

        // Derived struct deserialization alone also accepts a positional JSON array.
        deserializer.deserialize_map(Object)
    }
}

/// An owned password that is never formatted and is wiped on drop.
pub struct Password(Zeroizing<String>);

impl Password {
    /// Accepts at most 1024 UTF-8 bytes, without trimming or normalizing.
    /// The bound also applies to locally provisioned passwords.
    pub fn new(value: String) -> Option<Self> {
        let value = Zeroizing::new(value);
        (!value.is_empty() && value.len() <= 1024).then_some(Self(value))
    }

    /// Passes password bytes to the verifier. Never log or retain them.
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?)
            .ok_or_else(|| de::Error::custom("invalid password length"))
    }
}

/// An invalid or oversized sign-in body. Contains no request data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidSignInBody;

impl fmt::Display for InvalidSignInBody {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid password sign-in body")
    }
}

impl Error for InvalidSignInBody {}
