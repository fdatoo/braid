//! Content-addressed storage shared by packs, LFS, artifacts and caches.
//! Callers enforce ownership, authorization and quotas.

mod file;
mod memory;

pub use file::FileBlobStore;
pub use memory::MemoryBlobStore;

use braid_rt::{AsyncRead, Duration};
use std::{fmt, io, ops::Range, str::FromStr};

/// The SHA-256 of a blob's exact bytes, distinct from a Git object ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlobHash([u8; 32]);

impl BlobHash {
    /// Constructs a key from its full binary digest.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Returns the full binary digest.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = [0; 64];
        hex::encode_to_slice(self.0, &mut text).map_err(|_| fmt::Error)?;
        f.write_str(std::str::from_utf8(&text).map_err(|_| fmt::Error)?)
    }
}

impl FromStr for BlobHash {
    type Err = hex::FromHexError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut bytes = [0; 32];
        hex::decode_to_slice(text, &mut bytes)?;
        Ok(Self(bytes))
    }
}

/// Operation a presigned URL permits for exactly one blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresignVerb {
    /// Read the blob.
    Get,
    /// Upload the blob.
    Put,
}

/// Storage for immutable blobs. Existence of a hash does not grant access.
pub trait BlobStore: Send + Sync {
    /// A streaming reader for an opened blob.
    type Reader: AsyncRead + Send + Unpin + 'static;

    /// Consumes the stream and publishes its complete contents at the returned
    /// hash. Concurrent puts of the same content return the same hash. A failed
    /// or cancelled put may have published the complete blob, never a prefix.
    /// A persistent backend makes the publication durable before returning success.
    fn put(
        &self,
        stream: impl AsyncRead + Send + Unpin,
    ) -> impl Future<Output = io::Result<BlobHash>> + Send;

    /// Opens a snapshot of a blob, or returns `None` if absent. The optional
    /// range is half-open and must lie within the blob. Empty ranges, including
    /// at end of file, are valid. Invalid ranges on existing blobs return
    /// `InvalidInput`. Deletion does not invalidate an open reader.
    fn get(
        &self,
        hash: BlobHash,
        range: Option<Range<u64>>,
    ) -> impl Future<Output = io::Result<Option<Self::Reader>>> + Send;

    /// Returns a blob's length in bytes, or `None` if absent.
    fn stat(&self, hash: BlobHash) -> impl Future<Output = io::Result<Option<u64>>> + Send;

    /// Removes the blob if present. A persistent backend makes the removal
    /// durable before returning success.
    fn delete(&self, hash: BlobHash) -> impl Future<Output = io::Result<()>> + Send;

    /// Returns a URL scoped to the hash, verb and lifetime, if supported.
    /// The local backends do not issue URLs pending an HTTP integration.
    fn presign(
        &self,
        _hash: BlobHash,
        _verb: PresignVerb,
        _ttl: Duration,
    ) -> impl Future<Output = io::Result<String>> + Send {
        std::future::ready(Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "local blob presigning requires HTTP integration",
        )))
    }
}

fn validate_range(range: &Range<u64>, len: u64) -> io::Result<()> {
    if range.start > range.end || range.end > len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "byte range is outside the blob",
        ));
    }
    Ok(())
}
