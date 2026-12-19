use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{error::Error, fmt, str::FromStr};

/// Object formats supported by the repository layer.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgorithm {
    /// Git's SHA-1 object format, the only supported format for 1.0.
    Sha1,
}

const SHA1_BYTES: usize = 20;

/// A full Git object identifier, independent of an object database.
///
/// Storage callers supply the repository's format. Text and JSON use full,
/// lowercase hex on output. An abbreviated object name is not an `Oid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid([u8; SHA1_BYTES]);

impl Oid {
    /// Reads a full binary object ID in the supplied format.
    pub fn from_bytes(algorithm: HashAlgorithm, bytes: &[u8]) -> Result<Self, InvalidOid> {
        match algorithm {
            HashAlgorithm::Sha1 => bytes.try_into().map(Self).map_err(|_| InvalidOid),
        }
    }

    /// Returns the format of this identifier.
    pub const fn algorithm(self) -> HashAlgorithm {
        HashAlgorithm::Sha1
    }

    /// Returns the raw bytes, without making their length part of the API.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl FromStr for Oid {
    type Err = InvalidOid;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut bytes = [0; SHA1_BYTES];
        hex::decode_to_slice(text, &mut bytes).map_err(|_| InvalidOid)?;
        Ok(Self(bytes))
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = [0; SHA1_BYTES * 2];
        hex::encode_to_slice(self.0, &mut text).map_err(|_| fmt::Error)?;
        f.write_str(std::str::from_utf8(&text).map_err(|_| fmt::Error)?)
    }
}

impl Serialize for Oid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Oid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// The input is not a full object ID in a supported format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidOid;

impl fmt::Display for InvalidOid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected a full object ID in a supported format")
    }
}

impl Error for InvalidOid {}
