use braid_blob::{BlobHash, BlobStore, PresignVerb};
use braid_rt::{AsyncRead, Duration, oneshot};
use futures_util::{
    future::{Either, join, select},
    io::{AsyncReadExt, Cursor},
};
use std::{
    io::{self, ErrorKind},
    ops::Range,
    pin::Pin,
    task::{Context, Poll, ready},
};

pub const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
pub const AB: &str = "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603";
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const MULTI_CHUNK: &str = "fe4075e5a6fafd450ab76a05b3d313c2b465620122d2bd9ae0b9e5c1980feeeb";

pub async fn ranges_and_delete(store: &impl BlobStore) {
    let contents: Vec<_> = (0..=255).cycle().take(256 * 1027).collect();
    let hash = store.put(Cursor::new(&contents)).await.unwrap();
    assert_eq!(hash.to_string(), MULTI_CHUNK);
    let len = contents.len() as u64;
    assert_eq!(store.stat(hash).await.unwrap(), Some(len));
    assert_eq!(read(store, hash, None).await, contents);

    assert_eq!(read(store, hash, Some(0..1)).await, &contents[..1]);
    assert_eq!(
        read(store, hash, Some(65_530..65_542)).await,
        &contents[65_530..65_542]
    );
    assert_eq!(
        read(store, hash, Some(len - 2..len)).await,
        &contents[contents.len() - 2..]
    );
    assert!(read(store, hash, Some(len..len)).await.is_empty());
    for range in [0..len + 1, len + 1..len + 1, Range { start: 2, end: 1 }] {
        let Err(error) = store.get(hash, Some(range)).await else {
            panic!("invalid range was accepted");
        };
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    // A reader opened before deletion owns its snapshot.
    let mut open = store.get(hash, Some(2..5)).await.unwrap().unwrap();
    store.delete(hash).await.unwrap();
    store.delete(hash).await.unwrap();
    absent(store, hash).await;
    let mut remaining = Vec::new();
    open.read_to_end(&mut remaining).await.unwrap();
    assert_eq!(remaining, &contents[2..5]);

    let empty = store.put(Cursor::new(b"")).await.unwrap();
    assert_eq!(empty.to_string(), EMPTY);
    assert_eq!(store.stat(empty).await.unwrap(), Some(0));
    assert!(read(store, empty, Some(0..0)).await.is_empty());
    store.delete(empty).await.unwrap();

    let error = store
        .presign(hash, PresignVerb::Get, Duration::from_secs(60))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

pub async fn concurrent_same_put(store: &impl BlobStore) {
    let (a, a_parked, a_resume) = pause_after_prefix();
    let (b, b_parked, b_resume) = pause_after_prefix();
    let expected = ABC.parse().unwrap();
    let uploads = join(store.put(a), store.put(b));
    let release = async {
        a_parked.await.unwrap();
        b_parked.await.unwrap();
        absent(store, expected).await;
        a_resume.send(()).unwrap();
        b_resume.send(()).unwrap();
    };
    let ((a, b), ()) = join(uploads, release).await;
    assert_eq!(a.unwrap(), expected);
    assert_eq!(b.unwrap(), expected);
    assert_eq!(store.stat(expected).await.unwrap(), Some(3));
    assert_eq!(read(store, expected, None).await, b"abc");
}

pub async fn drop_mid_put(store: &impl BlobStore) {
    let (reader, parked, _resume) = pause_after_prefix();
    let Either::Right((Ok(()), stalled)) = select(Box::pin(store.put(reader)), parked).await else {
        panic!("put finished before reaching the pause");
    };
    no_interrupted_put(store).await;
    drop(stalled);
    no_interrupted_put(store).await;
}

pub async fn no_interrupted_put(store: &impl BlobStore) {
    absent(store, ABC.parse().unwrap()).await;
    absent(store, AB.parse().unwrap()).await;
}

pub async fn put_abc(store: &impl BlobStore) -> BlobHash {
    let hash = ABC.parse().unwrap();
    assert_eq!(store.put(Cursor::new(b"abc")).await.unwrap(), hash);
    assert_eq!(read(store, hash, None).await, b"abc");
    hash
}

pub async fn read(store: &impl BlobStore, hash: BlobHash, range: Option<Range<u64>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    store
        .get(hash, range)
        .await
        .unwrap()
        .unwrap()
        .read_to_end(&mut bytes)
        .await
        .unwrap();
    bytes
}

pub async fn absent(store: &impl BlobStore, hash: BlobHash) {
    assert_eq!(store.stat(hash).await.unwrap(), None);
    assert!(store.get(hash, None).await.unwrap().is_none());
}

pub struct PausedReader {
    prefix: Cursor<&'static [u8]>,
    suffix: Cursor<&'static [u8]>,
    parked: Option<oneshot::Sender<()>>,
    resume: Option<oneshot::Receiver<()>>,
}

impl AsyncRead for PausedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let read = ready!(Pin::new(&mut self.prefix).poll_read(cx, buf))?;
        if read != 0 || buf.is_empty() {
            return Poll::Ready(Ok(read));
        }
        if let Some(parked) = self.parked.take() {
            parked.send(()).unwrap();
        }
        if let Some(resume) = &mut self.resume {
            ready!(Pin::new(resume).poll(cx)).unwrap();
            self.resume = None;
        }
        Pin::new(&mut self.suffix).poll_read(cx, buf)
    }
}

pub fn pause_after_prefix() -> (PausedReader, oneshot::Receiver<()>, oneshot::Sender<()>) {
    let (parked, reached) = oneshot::channel();
    let (resume, wait) = oneshot::channel();
    let reader = PausedReader {
        prefix: Cursor::new(b"ab"),
        suffix: Cursor::new(b"c"),
        parked: Some(parked),
        resume: Some(wait),
    };
    (reader, reached, resume)
}
