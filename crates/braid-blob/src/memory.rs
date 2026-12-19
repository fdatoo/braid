use crate::{BlobHash, BlobStore, validate_range};
use braid_rt::AsyncRead;
use futures_util::io::{AsyncReadExt, Cursor, Take};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    ops::Range,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

/// In-memory blob store for simulation. Clones share blobs and fault state.
#[derive(Clone, Default)]
pub struct MemoryBlobStore(Arc<State>);

type Blobs = BTreeMap<BlobHash, Arc<[u8]>>;

#[derive(Default)]
struct State {
    blobs: Mutex<Blobs>,
    tear_next: AtomicBool,
}

impl MemoryBlobStore {
    /// Makes the next put that starts polling read at most one chunk and then
    /// fail without publishing anything. Existing blobs are unchanged.
    pub fn tear_next_write(&self) {
        self.0.tear_next.store(true, Ordering::Relaxed);
    }

    fn blobs(&self) -> io::Result<MutexGuard<'_, Blobs>> {
        self.0
            .blobs
            .lock()
            .map_err(|_| io::Error::other("memory blob store lock poisoned"))
    }
}

impl BlobStore for MemoryBlobStore {
    type Reader = Take<Cursor<Arc<[u8]>>>;

    async fn put(&self, mut stream: impl AsyncRead + Send + Unpin) -> io::Result<BlobHash> {
        if self.0.tear_next.swap(false, Ordering::Relaxed) {
            let read = stream.read(&mut [0; 4096]).await?;
            return Err(io::Error::other(format!(
                "simulated torn blob write after {read} bytes"
            )));
        }

        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await?;
        let hash = BlobHash::from_bytes(Sha256::digest(&bytes).into());
        let bytes = Arc::from(bytes);
        self.blobs()?.entry(hash).or_insert(bytes);
        Ok(hash)
    }

    async fn get(
        &self,
        hash: BlobHash,
        range: Option<Range<u64>>,
    ) -> io::Result<Option<Self::Reader>> {
        let Some(bytes) = self.blobs()?.get(&hash).cloned() else {
            return Ok(None);
        };
        let len = bytes.len() as u64;
        let range = range.unwrap_or(0..len);
        validate_range(&range, len)?;
        let mut reader = Cursor::new(bytes);
        reader.set_position(range.start);
        Ok(Some(reader.take(range.end - range.start)))
    }

    async fn stat(&self, hash: BlobHash) -> io::Result<Option<u64>> {
        Ok(self.blobs()?.get(&hash).map(|bytes| bytes.len() as u64))
    }

    async fn delete(&self, hash: BlobHash) -> io::Result<()> {
        let removed = self.blobs()?.remove(&hash);
        drop(removed);
        Ok(())
    }
}
