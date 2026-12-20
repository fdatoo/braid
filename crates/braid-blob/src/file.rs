use crate::{BlobHash, BlobStore, validate_range};
use braid_rt::{AsyncRead, File, Runtime};
use futures_util::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, Take};
use sha2::{Digest, Sha256};
use std::{
    io::{self, ErrorKind, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
};

/// Filesystem blob storage using only the injected runtime for I/O.
#[derive(Clone)]
pub struct FileBlobStore<R> {
    rt: R,
    blobs: PathBuf,
    quarantine: PathBuf,
}

impl<R: Runtime> FileBlobStore<R> {
    /// Opens a store in an existing, durably installed, Braid-owned data
    /// directory. The `blobs` and `quarantine` directories must share a
    /// filesystem. A cross-filesystem rename fails rather than copying.
    ///
    /// Cancellation or a crash can leave an orphan in quarantine. The store
    /// never reads these paths as blobs and does not sweep them on open.
    pub async fn open(rt: R, root: &Path) -> io::Result<Self> {
        rt.sync_dir(root).await?;
        let blobs = root.join("blobs");
        let quarantine = root.join("quarantine");
        rt.create_dir_all(&blobs).await?;
        rt.create_dir_all(&quarantine).await?;
        rt.sync_dir(root).await?;
        Ok(Self {
            rt,
            blobs,
            quarantine,
        })
    }

    fn blob_path(&self, hash: BlobHash) -> (PathBuf, PathBuf) {
        let hex = hash.to_string();
        let shard = self.blobs.join(&hex[..2]);
        let path = shard.join(hex);
        (shard, path)
    }

    /// Verifies that the staging and publication directories accept and sync
    /// writes, including the same-filesystem rename used for publication.
    /// Probe names are outside the blob namespace and never served.
    pub async fn check_writable(&self) -> io::Result<()> {
        let (stage, mut file) = self.create_stage(&self.quarantine).await?;
        let result = async {
            file.write_all(b"ready").await?;
            file.sync_all().await?;
            drop(file);
            // Reserve the destination before replacing it to ensure no
            // other probe or file can own that name.
            let (destination, reservation) = self.create_stage(&self.blobs).await?;
            drop(reservation);
            let moved = self.rt.rename(&stage, &destination).await;
            let removed = self.rt.remove_file(&destination).await;
            moved.and(removed)
        }
        .await;
        let cleaned = missing_as_none(self.rt.remove_file(&stage).await);
        result.and(cleaned)?;
        self.rt.sync_dir(&self.quarantine).await?;
        self.rt.sync_dir(&self.blobs).await
    }

    async fn create_stage(&self, directory: &Path) -> io::Result<(PathBuf, R::File)> {
        for _ in 0..8 {
            let mut nonce = [0; 16];
            self.rt.fill_bytes(&mut nonce)?;
            let path = directory.join(format!("blob-{}.tmp", hex::encode(nonce)));
            match self.rt.create_file(&path).await {
                Ok(file) => return Ok((path, file)),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "could not reserve a unique blob staging path",
        ))
    }

    async fn stage_and_rename(
        &self,
        mut stream: impl AsyncRead + Send + Unpin,
        mut file: R::File,
        stage: &Path,
    ) -> io::Result<(BlobHash, PathBuf)> {
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let n = stream.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            let bytes = &buffer[..n];
            file.write_all(bytes).await?;
            hasher.update(bytes);
        }
        file.sync_all().await?;
        drop(file);

        let hash = BlobHash::from_bytes(hasher.finalize().into());
        let (shard, path) = self.blob_path(hash);
        self.rt.create_dir_all(&shard).await?;
        // Persist the shard entry even if another put just created it.
        self.rt.sync_dir(&self.blobs).await?;
        self.rt.rename(stage, &path).await?;
        Ok((hash, shard))
    }
}

impl<R: Runtime> BlobStore for FileBlobStore<R> {
    type Reader = Take<R::File>;

    async fn put(&self, stream: impl AsyncRead + Send + Unpin) -> io::Result<BlobHash> {
        let (stage, file) = self.create_stage(&self.quarantine).await?;
        let (hash, shard) = match self.stage_and_rename(stream, file, &stage).await {
            Ok(published) => published,
            Err(err) => {
                let _ = self.rt.remove_file(&stage).await;
                return Err(err);
            }
        };
        self.rt.sync_dir(&shard).await?;
        self.rt.sync_dir(&self.quarantine).await?;
        Ok(hash)
    }

    async fn get(
        &self,
        hash: BlobHash,
        range: Option<Range<u64>>,
    ) -> io::Result<Option<Self::Reader>> {
        let (_, path) = self.blob_path(hash);
        let Some(mut file) = missing_as_none(self.rt.open_file(&path).await)? else {
            return Ok(None);
        };
        let limit = if let Some(range) = range {
            // Check the opened file, not a pathname that can be deleted or replaced.
            let len = file.seek(SeekFrom::End(0)).await?;
            validate_range(&range, len)?;
            file.seek(SeekFrom::Start(range.start)).await?;
            range.end - range.start
        } else {
            u64::MAX
        };
        Ok(Some(file.take(limit)))
    }

    async fn stat(&self, hash: BlobHash) -> io::Result<Option<u64>> {
        let (_, path) = self.blob_path(hash);
        missing_as_none(self.rt.file_len(&path).await)
    }

    async fn delete(&self, hash: BlobHash) -> io::Result<()> {
        let (shard, path) = self.blob_path(hash);
        missing_as_none(self.rt.remove_file(&path).await)?;
        // Sync even on a missing blob: a previous delete may have unlinked
        // it but failed to sync. Shards are never removed by this store.
        missing_as_none(self.rt.sync_dir(&shard).await)?;
        Ok(())
    }
}

fn missing_as_none<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}
