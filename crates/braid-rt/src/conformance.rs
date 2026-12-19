//! Runtime contract checks shared by live and simulated adapters.

use crate::{Duration, Elapsed, File, Runtime, TcpListener, broadcast, mpsc, oneshot};
use futures_util::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use std::{
    future::{pending, poll_fn, ready},
    io::{ErrorKind, SeekFrom},
    net::{Ipv4Addr, SocketAddr},
    num::NonZeroUsize,
    path::Path,
    pin::{Pin, pin},
    task::Poll,
};

/// Exercises the runtime on its own executor. Supply an existing, empty
/// scratch directory in the runtime's filesystem and allow IPv4 loopback.
/// The caller owns the directory and any leftover fixtures after failure.
///
/// # Panics
///
/// Panics on a contract violation, an I/O error on the fixtures, or failure
/// to finish the suite within its monotonic time budget.
pub async fn run<R: Runtime>(rt: R, root: &Path) {
    rt.timeout(Duration::from_secs(30), async {
        tasks_and_channels(&rt).await;
        deadlines(&rt).await;
        files(&rt, root).await;
        sockets(&rt).await;
    })
    .await
    .expect("runtime conformance exceeded its time budget");
}

async fn tasks_and_channels(rt: &impl Runtime) {
    assert_eq!(rt.spawn(ready(42)).join().await.unwrap(), 42);

    let (start, wait) = oneshot::channel();
    let (reply, done) = oneshot::channel();
    let task = rt.spawn(async move {
        wait.await.unwrap();
        reply.send("finished").unwrap();
    });
    drop(task);
    start.send(()).unwrap();
    assert_eq!(done.await.unwrap(), "finished");

    let (send, mut receive) = mpsc::channel(NonZeroUsize::MIN);
    send.try_send(1).unwrap();
    assert_eq!(send.try_send(2), Err(mpsc::TrySendError::Full(2)));
    let producer = rt.spawn(async move { send.send(2).await.unwrap() });
    assert_eq!(receive.recv().await, Some(1));
    assert_eq!(receive.recv().await, Some(2));
    producer.join().await.unwrap();
    assert_eq!(receive.recv().await, None);

    let publish = broadcast::channel(NonZeroUsize::MIN);
    let mut fast = publish.subscribe();
    let mut slow = publish.subscribe();
    for value in [1, 2] {
        assert!(publish.publish(value));
        assert_eq!(fast.recv().await, Ok(value));
    }
    drop(publish);
    assert_eq!(slow.recv().await, Err(broadcast::RecvError::Overflowed(1)));
    assert_eq!(slow.recv().await, Ok(2));
    assert_eq!(slow.recv().await, Err(broadcast::RecvError::Closed));
}

async fn deadlines(rt: &impl Runtime) {
    const SHORT_WAIT_MICROS: u64 = 5_000;
    let short_wait = Duration::from_micros(SHORT_WAIT_MICROS);
    let clone = rt.clone();
    let lazy = rt.sleep(short_wait);
    rt.sleep(short_wait).await;
    let start = rt.monotonic_micros();
    lazy.await;
    assert!(clone.monotonic_micros() >= start + SHORT_WAIT_MICROS);

    assert_eq!(rt.timeout(Duration::ZERO, ready(42)).await, Err(Elapsed));
    // A positive deadline must also win when work becomes ready after expiry.
    let (send, receive) = oneshot::channel();
    let tie_wait = Duration::from_millis(25);
    let mut work = pin!(rt.timeout(tie_wait, receive));
    expect_pending(work.as_mut()).await;
    rt.sleep(tie_wait).await;
    send.send(42).unwrap();
    assert_eq!(work.await, Err(Elapsed));

    let long_wait = Duration::from_secs(60);
    assert_eq!(rt.timeout(long_wait, ready(42)).await, Ok(42));
    let (guard, dropped) = oneshot::channel::<()>();
    let work = async move {
        pending::<()>().await;
        drop(guard);
    };
    let start = rt.monotonic_micros();
    assert_eq!(rt.timeout(short_wait, work).await, Err(Elapsed));
    assert!(rt.monotonic_micros() >= start + SHORT_WAIT_MICROS);
    assert!(dropped.await.is_err(), "timed out work was not dropped");
}

async fn expect_pending(mut future: Pin<&mut impl Future>) {
    poll_fn(|cx| {
        assert!(future.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
}

async fn files(rt: &impl Runtime, root: &Path) {
    let staging = root.join("staging");
    let output = root.join("output/nested");
    rt.create_dir_all(&staging).await.unwrap();
    rt.create_dir_all(&output).await.unwrap();
    rt.create_dir_all(&output).await.unwrap();
    let pending = staging.join("pending");
    let ready = output.join("ready");
    assert_error(rt.open_file(&pending).await, ErrorKind::NotFound);
    assert_error(rt.file_len(&pending).await, ErrorKind::NotFound);

    let mut file = rt.create_file(&pending).await.unwrap();
    assert!(file.read(&mut [0; 1]).await.is_err());
    file.write_all(b"abcdef").await.unwrap();
    assert_eq!(file.seek(SeekFrom::Start(2)).await.unwrap(), 2);
    file.write_all(b"XY").await.unwrap();
    file.sync_all().await.unwrap();
    drop(file);

    assert_error(rt.create_file(&pending).await, ErrorKind::AlreadyExists);
    assert_eq!(rt.file_len(&pending).await.unwrap(), 6);
    assert!(rt.sync_dir(&pending).await.is_err());

    let mut previous = rt.create_file(&ready).await.unwrap();
    previous.write_all(b"old contents").await.unwrap();
    previous.sync_all().await.unwrap();
    drop(previous);
    rt.rename(&pending, &ready).await.unwrap();
    rt.sync_dir(&staging).await.unwrap();
    rt.sync_dir(&output).await.unwrap();
    assert_error(rt.open_file(&pending).await, ErrorKind::NotFound);
    assert_eq!(rt.file_len(&ready).await.unwrap(), 6);

    let mut file = rt.open_file(&ready).await.unwrap();
    assert!(file.write(b"do not write").await.is_err());
    let mut contents = Vec::new();
    file.read_to_end(&mut contents).await.unwrap();
    assert_eq!(contents, b"abXYef");
    assert_eq!(file.seek(SeekFrom::End(-2)).await.unwrap(), 4);
    let mut tail = [0; 2];
    file.read_exact(&mut tail).await.unwrap();
    assert_eq!(&tail, b"ef");
    drop(file);
    rt.remove_file(&ready).await.unwrap();
    assert_error(rt.file_len(&ready).await, ErrorKind::NotFound);
}

fn assert_error<T>(result: std::io::Result<T>, expected: ErrorKind) {
    assert_eq!(result.err().map(|err| err.kind()), Some(expected));
}

async fn sockets(rt: &impl Runtime) {
    let localhost = Ipv4Addr::LOCALHOST;
    let mut listener = rt
        .listen_tcp(SocketAddr::from((localhost, 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    assert_eq!(address.ip(), localhost);
    assert_ne!(address.port(), 0);

    {
        let mut accept = pin!(listener.accept());
        expect_pending(accept.as_mut()).await;
    }
    let server = rt.spawn(async move {
        let (mut stream, peer) = listener.accept().await.unwrap();
        assert_eq!(peer.ip(), localhost);
        assert_ne!(peer.port(), 0);
        let mut request = [0; 4];
        stream.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"ping");
        stream.write_all(b"pong").await.unwrap();
        stream.flush().await.unwrap();
    });

    let mut client = rt.connect_tcp(address).await.unwrap();
    client.write_all(b"ping").await.unwrap();
    client.flush().await.unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).await.unwrap();
    assert_eq!(response, b"pong");
    server.join().await.unwrap();
}
