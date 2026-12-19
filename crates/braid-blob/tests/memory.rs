//! Blob store conformance on the in-memory adapter.

mod conformance;

use braid_blob::{BlobStore, MemoryBlobStore};
use braid_rt::{Duration, Runtime};
use futures_util::io::Cursor;
use rt_tokio::Executor;
use std::io::ErrorKind;

fn run(test: impl Future<Output = ()> + Send) {
    let executor = Executor::new().unwrap();
    executor
        .block_on(executor.handle().timeout(Duration::from_secs(10), test))
        .unwrap();
}

#[test]
fn ranges_and_delete() {
    run(conformance::ranges_and_delete(&MemoryBlobStore::default()));
}

#[test]
fn concurrent_same_put() {
    run(conformance::concurrent_same_put(&MemoryBlobStore::default()));
}

#[test]
fn drop_mid_put() {
    run(async {
        let store = MemoryBlobStore::default();
        conformance::drop_mid_put(&store).await;
        conformance::put_abc(&store).await;
    });
}

#[test]
fn tear_next_write_is_shared_one_shot_and_preserves_committed_blobs() {
    run(async {
        let store = MemoryBlobStore::default();
        let hash = conformance::ABC.parse().unwrap();
        store.clone().tear_next_write();
        let error = store.put(Cursor::new(b"abc")).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
        conformance::absent(&store, hash).await;
        assert_eq!(store.put(Cursor::new(b"abc")).await.unwrap(), hash);

        store.tear_next_write();
        assert!(store.put(Cursor::new(b"abc")).await.is_err());
        assert_eq!(conformance::read(&store, hash, None).await, b"abc");
        assert_eq!(store.put(Cursor::new(b"abc")).await.unwrap(), hash);
    });
}
