//! Blob store conformance on the filesystem adapter with live I/O.

mod conformance;

use braid_blob::{BlobStore, FileBlobStore};
use braid_rt::{Duration, Runtime};
use rt_tokio::{Executor, TokioRuntime};
use std::path::PathBuf;

fn run<F: Future<Output = ()> + Send>(test: impl FnOnce(TokioRuntime, PathBuf) -> F) {
    let root = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor
        .block_on(rt.timeout(
            Duration::from_secs(10),
            test(rt.clone(), root.path().to_owned()),
        ))
        .unwrap();
    root.close().unwrap();
}

#[test]
fn ranges_and_delete() {
    run(|rt, root| async move {
        let store = FileBlobStore::open(rt, &root).await.unwrap();
        conformance::ranges_and_delete(&store).await;
    });
}

#[test]
fn concurrent_same_put() {
    run(|rt, root| async move {
        let store = FileBlobStore::open(rt, &root).await.unwrap();
        conformance::concurrent_same_put(&store).await;
    });
}

#[test]
fn drop_mid_put_and_reopen() {
    run(|rt, root| async move {
        let store = FileBlobStore::open(rt.clone(), &root).await.unwrap();
        conformance::drop_mid_put(&store).await;
        drop(store);

        let reopened = FileBlobStore::open(rt, &root).await.unwrap();
        conformance::no_interrupted_put(&reopened).await;
        conformance::put_abc(&reopened).await;
    });
}

#[test]
fn successful_put_and_delete_survive_reopen() {
    run(|rt, root| async move {
        let store = FileBlobStore::open(rt.clone(), &root).await.unwrap();
        let hash = conformance::put_abc(&store).await;
        drop(store);
        let path = root.join("blobs/ba").join(conformance::ABC);
        assert_eq!(rt.file_len(&path).await.unwrap(), 3);

        let reopened = FileBlobStore::open(rt.clone(), &root).await.unwrap();
        assert_eq!(conformance::read(&reopened, hash, None).await, b"abc");
        reopened.delete(hash).await.unwrap();
        drop(reopened);
        let reopened = FileBlobStore::open(rt, &root).await.unwrap();
        conformance::absent(&reopened, hash).await;
    });
}
