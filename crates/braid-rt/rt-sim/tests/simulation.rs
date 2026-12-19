//! Observable scheduling, fault and recovery behavior.

use braid_rt::{
    AsyncRead, AsyncSeek, AsyncWrite, Clock, Duration, File, Rng, Runtime, TcpListener,
};
use rt_sim::{Simulation, SocketFault, Step};
use std::{
    future::{Future, pending, poll_fn},
    io::{ErrorKind, SeekFrom},
    num::NonZeroUsize,
    path::Path,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
};

async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

fn finish(sim: &mut Simulation) {
    for _ in 0..200 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("stalled simulation:\n{}", sim.trace()),
            _ => {}
        }
    }
    panic!("step limit exceeded:\n{}", sim.trace());
}

fn until(sim: &mut Simulation, mut reached: impl FnMut() -> bool) {
    for _ in 0..200 {
        if reached() {
            return;
        }
        assert!(
            !matches!(sim.step(), Step::Complete | Step::Stalled),
            "{}",
            sim.trace()
        );
    }
    panic!("checkpoint not reached:\n{}", sim.trace());
}

fn replay(seed: u64, draw_entropy: bool) -> (Vec<u8>, u64, String) {
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    let output = Arc::new(Mutex::new(Vec::new()));
    let (send, mut receive) = braid_rt::mpsc::channel(NonZeroUsize::MIN);
    let clock = rt.clone();
    let result = output.clone();
    rt.spawn_detached(async move {
        while let Some(byte) = receive.recv().await {
            result.lock().unwrap().push(byte);
            clock.sleep(Duration::from_micros(3)).await;
        }
    });
    for byte in 0..4 {
        let worker = rt.clone();
        let send = send.clone();
        rt.spawn_detached(async move {
            for _ in 0..2 {
                if draw_entropy {
                    worker.fill_bytes(&mut [0; 17]).unwrap();
                }
                yield_now().await;
                send.send(byte).await.unwrap();
            }
        });
    }
    drop(send);
    finish(&mut sim);
    (
        Arc::into_inner(output).unwrap().into_inner().unwrap(),
        sim.trace_hash(),
        sim.trace().into(),
    )
}

#[test]
fn replay_hash_and_output_are_seeded() {
    let run = replay(42, false);
    assert_eq!(run.1, 0xcaed_c7e5_9245_41e2);
    let different = replay(43, false);
    assert_ne!(run.0, different.0);
    assert_ne!(run.1, different.1);
    let seed = match std::env::var("BRAID_SEED") {
        Ok(value) => value.parse().expect("BRAID_SEED must be a u64"),
        Err(std::env::VarError::NotPresent) => 42,
        Err(error) => panic!("invalid BRAID_SEED: {error}"),
    };
    let run = replay(seed, false);
    assert_eq!(run, replay(seed, false), "seed {seed}");
    assert_eq!(
        run,
        replay(seed, true),
        "shell entropy perturbed seed {seed}"
    );
    let mut arrived = run.0;
    arrived.sort_unstable();
    assert_eq!(arrived, [0, 0, 1, 1, 2, 2, 3, 3]);
}

#[test]
fn stale_wakers_cannot_schedule_completed_or_restarted_tasks() {
    let mut sim = Simulation::new(0);
    let slot = Arc::new(Mutex::new(None));
    let save = slot.clone();
    sim.runtime().spawn_detached(poll_fn(move |cx| {
        *save.lock().unwrap() = Some(cx.waker().clone());
        Poll::Ready(())
    }));
    assert_eq!(sim.step(), Step::Polled);
    let stale = slot.lock().unwrap().take().unwrap();
    stale.wake_by_ref();
    assert_eq!(sim.step(), Step::Complete);
    sim.crash_and_restart(|_| pending());
    assert_eq!(sim.step(), Step::Polled);
    assert_eq!(sim.step(), Step::Stalled);
    stale.wake();
    assert_eq!(sim.step(), Step::Stalled);
}

#[test]
fn jumps_only_when_blocked_and_wakes_all_at_the_deadline() {
    let mut sim = Simulation::new(42);
    let rt = sim.runtime();
    let woke = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 {
        let worker = rt.clone();
        let woke = woke.clone();
        rt.spawn_detached(async move {
            worker.sleep(Duration::from_micros(10)).await;
            assert_eq!(worker.monotonic_micros(), 10);
            assert_eq!(worker.now().as_unix_micros(), -10);
            woke.fetch_add(1, Ordering::Relaxed);
        });
    }
    let worker = rt.clone();
    rt.spawn_detached(async move {
        for _ in 0..3 {
            assert_eq!(worker.monotonic_micros(), 0);
            yield_now().await;
        }
    });
    sim.jump_wall(30);
    assert_eq!(rt.now().as_unix_micros(), 30);
    for _ in 0..6 {
        assert_eq!(sim.step(), Step::Polled);
        assert_eq!(rt.monotonic_micros(), 0);
    }
    sim.jump_wall(-50);
    assert_eq!(rt.now().as_unix_micros(), -20);
    assert_eq!(sim.step(), Step::AdvancedTime);
    assert_eq!(rt.monotonic_micros(), 10);
    assert_eq!(woke.load(Ordering::Relaxed), 0);
    assert_eq!(sim.step(), Step::Polled);
    assert_eq!(sim.step(), Step::Polled);
    assert_eq!(woke.load(Ordering::Relaxed), 2);
    assert_eq!(sim.step(), Step::Complete);
}

#[test]
fn timers_start_on_poll_and_cancel_without_future_time_jumps() {
    let mut sim = Simulation::new(1);
    let rt = sim.runtime();
    let worker = rt.clone();
    rt.spawn_detached(async move {
        let late = worker.sleep(Duration::from_nanos(1));
        worker.sleep(Duration::from_micros(5)).await;
        {
            let mut cancelled = pin!(worker.sleep(Duration::from_secs(60)));
            poll_fn(|cx| {
                assert!(cancelled.as_mut().poll(cx).is_pending());
                assert!(cancelled.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
        }
        assert_eq!(
            worker.timeout(Duration::ZERO, pending::<()>()).await,
            Err(braid_rt::Elapsed)
        );
        assert_eq!(
            worker.timeout(Duration::from_secs(60), async { 7 }).await,
            Ok(7)
        );
        assert_eq!(
            worker
                .timeout(
                    Duration::from_micros(2),
                    worker.sleep(Duration::from_micros(2))
                )
                .await,
            Err(braid_rt::Elapsed),
        );
        // A nonzero sub-microsecond sleep is not immediately ready.
        let mut late = pin!(late);
        poll_fn(|cx| {
            assert!(late.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        late.await;
        assert_eq!(worker.monotonic_micros(), 7);
    });
    finish(&mut sim);
    assert_eq!(rt.monotonic_micros(), 7);
    assert!(sim.trace().contains("7001 advance"));
}

async fn write(writer: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> std::io::Result<usize> {
    poll_fn(|cx| Pin::new(&mut *writer).poll_write(cx, bytes)).await
}

async fn read(reader: &mut (impl AsyncRead + Unpin), bytes: &mut [u8]) -> usize {
    poll_fn(|cx| Pin::new(&mut *reader).poll_read(cx, bytes))
        .await
        .unwrap()
}

async fn seek(file: &mut (impl AsyncSeek + Unpin), position: SeekFrom) -> std::io::Result<u64> {
    poll_fn(|cx| Pin::new(&mut *file).poll_seek(cx, position)).await
}

async fn read_file<R: Runtime>(rt: &R, name: &str) -> Vec<u8> {
    let mut file = rt.open_file(Path::new(name)).await.unwrap();
    let mut bytes = Vec::new();
    let mut chunk = [0; 4];
    loop {
        let n = read(&mut file, &mut chunk).await;
        if n == 0 {
            return bytes;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
}

#[test]
fn torn_writes_and_sync_failures_obey_the_crash_boundary() {
    let mut sim = Simulation::new(42);
    let rt = sim.runtime();
    let writer = rt.clone();
    let stage = Arc::new(AtomicUsize::new(0));
    let checkpoint = stage.clone();
    let _old_task = rt.spawn(async move {
        writer.create_dir_all(Path::new("/repo")).await.unwrap();
        writer.sync_dir(Path::new("/")).await.unwrap();
        let mut durable = writer.create_file(Path::new("/repo/base")).await.unwrap();
        assert_eq!(write(&mut durable, b"abcd").await.unwrap(), 4);
        durable.sync_all().await.unwrap();
        writer.sync_dir(Path::new("/repo")).await.unwrap();
        checkpoint.store(1, Ordering::Relaxed);
        yield_now().await;

        assert_eq!(seek(&mut durable, SeekFrom::Start(1)).await.unwrap(), 1);
        assert_eq!(
            write(&mut durable, b"XYZ").await.unwrap_err().kind(),
            ErrorKind::Other
        );
        assert_eq!(seek(&mut durable, SeekFrom::Current(0)).await.unwrap(), 3);
        assert_eq!(read_file(&writer, "/repo/base").await, b"aXYd");
        assert_eq!(
            durable.sync_all().await.unwrap_err().kind(),
            ErrorKind::Other
        );
        let mut unsynced = writer
            .create_file(Path::new("/repo/no-data"))
            .await
            .unwrap();
        write(&mut unsynced, b"lost").await.unwrap();
        writer.sync_dir(Path::new("/repo")).await.unwrap();
        let mut not_linked = writer
            .create_file(Path::new("/repo/no-name"))
            .await
            .unwrap();
        write(&mut not_linked, b"synced").await.unwrap();
        not_linked.sync_all().await.unwrap();
        checkpoint.store(2, Ordering::Relaxed);
        yield_now().await;
        panic!("crash did not discard a ready task");
    });
    until(&mut sim, || stage.load(Ordering::Relaxed) == 1);
    sim.tear_next_write(2);
    sim.fail_next_sync();
    until(&mut sim, || stage.load(Ordering::Relaxed) == 2);
    sim.crash_and_restart(move |fresh| async move {
        assert_eq!(read_file(&fresh, "/repo/base").await, b"abcd");
        assert!(read_file(&fresh, "/repo/no-data").await.is_empty());
        assert!(matches!(fresh.open_file(Path::new("/repo/no-name")).await, Err(e) if e.kind() == ErrorKind::NotFound));
        assert!(rt.file_len(Path::new("/repo/base")).await.is_err(), "stale runtime reached fresh disk");
    });
    finish(&mut sim);
}

#[test]
fn failed_directory_sync_does_not_publish_rename() {
    let mut sim = Simulation::new(0);
    let rt = sim.runtime();
    let worker = rt.clone();
    let moved = Arc::new(AtomicUsize::new(0));
    let checkpoint = moved.clone();
    rt.spawn_detached(async move {
        let mut file = worker.create_file(Path::new("pending")).await.unwrap();
        write(&mut file, b"data").await.unwrap();
        file.sync_all().await.unwrap();
        worker.sync_dir(Path::new("/")).await.unwrap();
        worker
            .rename(Path::new("pending"), Path::new("ready"))
            .await
            .unwrap();
        assert_eq!(read_file(&worker, "ready").await, b"data");
        checkpoint.store(1, Ordering::Relaxed);
        // No explicit yield between rename and sync: the harness can still
        // inject before the durability boundary.
        assert_eq!(
            worker.sync_dir(Path::new("/")).await.unwrap_err().kind(),
            ErrorKind::Other
        );
    });
    until(&mut sim, || moved.load(Ordering::Relaxed) == 1);
    sim.fail_next_sync();
    finish(&mut sim);
    sim.crash_and_restart(|rt| async move {
        assert!(rt.file_len(Path::new("ready")).await.is_err());
        assert_eq!(read_file(&rt, "pending").await, b"data");
    });
    finish(&mut sim);
}

#[test]
fn atomic_rename_preserves_open_handles_and_needs_both_parents_synced() {
    let mut sim = Simulation::new(3);
    let rt = sim.runtime();
    let writer = rt.clone();
    rt.spawn_detached(async move {
        for dir in ["/left", "/right", "/transient/child"] {
            writer.create_dir_all(Path::new(dir)).await.unwrap();
        }
        writer.sync_dir(Path::new("/")).await.unwrap();
        let mut source = writer.create_file(Path::new("/left/staged")).await.unwrap();
        let mut old = writer.create_file(Path::new("/right/ready")).await.unwrap();
        write(&mut source, b"new").await.unwrap();
        write(&mut old, b"old").await.unwrap();
        old.sync_all().await.unwrap();
        source.sync_all().await.unwrap();
        writer.sync_dir(Path::new("/left")).await.unwrap();
        writer.sync_dir(Path::new("/right")).await.unwrap();
        let old = writer.open_file(Path::new("/right/ready")).await.unwrap();
        writer
            .rename(Path::new("/left/staged"), Path::new("/right/ready"))
            .await
            .unwrap();
        assert!(writer.file_len(Path::new("/left/staged")).await.is_err());
        assert_eq!(read_file(&writer, "/right/ready").await, b"new");
        let mut old = old;
        let mut bytes = [0; 3];
        assert_eq!(read(&mut old, &mut bytes).await, 3);
        assert_eq!(&bytes, b"old");
        writer.sync_dir(Path::new("/right")).await.unwrap();
    });
    finish(&mut sim);
    sim.crash_and_restart(|rt| async move {
        assert_eq!(read_file(&rt, "/left/staged").await, b"new");
        assert_eq!(read_file(&rt, "/right/ready").await, b"new");
        assert!(rt.sync_dir(Path::new("/transient/child")).await.is_err());
        rt.remove_file(Path::new("/left/staged")).await.unwrap();
        rt.sync_dir(Path::new("/left")).await.unwrap();
    });
    finish(&mut sim);
    sim.crash_and_restart(|rt| async move {
        assert!(rt.file_len(Path::new("/left/staged")).await.is_err());
        assert_eq!(read_file(&rt, "/right/ready").await, b"new");
    });
    finish(&mut sim);
}

#[test]
fn sockets_can_drop_delay_duplicate_and_reorder_writes() {
    let mut sim = Simulation::new(42);
    let rt = sim.runtime();
    let worker = rt.clone();
    rt.spawn_detached(async move {
        let mut listen = worker
            .listen_tcp("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let addr = listen.local_addr().unwrap();
        assert_ne!(addr.port(), 0);
        let mut send = worker.connect_tcp(addr).await.unwrap();
        let (mut recv, peer) = listen.accept().await.unwrap();
        assert_eq!(peer.ip(), addr.ip());
        assert_ne!(peer.port(), addr.port());
        for byte in b"abcd" {
            yield_now().await;
            assert_eq!(write(&mut send, &[*byte]).await.unwrap(), 1);
        }
        poll_fn(|cx| Pin::new(&mut send).poll_close(cx))
            .await
            .unwrap();
        let mut bytes = [0; 4];
        let n = read(&mut recv, &mut bytes).await;
        assert_eq!(&bytes[..n], b"cdd");
        assert_eq!(worker.monotonic_micros(), 0);
        assert_eq!(read(&mut recv, &mut bytes).await, 1);
        assert_eq!(bytes[0], b'b');
        assert_eq!(worker.monotonic_micros(), 7);
        assert_eq!(read(&mut recv, &mut bytes).await, 0);
        assert_eq!(write(&mut recv, b"reply").await.unwrap(), 5);
        assert_eq!(read(&mut send, &mut bytes).await, 4);
        assert_eq!(&bytes, b"repl");
        assert_eq!(read(&mut send, &mut bytes).await, 1);
        assert_eq!(bytes[0], b'y');
    });
    assert_eq!(sim.step(), Step::Polled);
    for fault in [
        SocketFault::Drop,
        SocketFault::Delay(Duration::from_micros(7)),
        SocketFault::Duplicate,
    ] {
        // The last fault applies to d; leave c unaffected.
        if fault == SocketFault::Duplicate {
            assert_eq!(sim.step(), Step::Polled);
        }
        sim.fault_next_write(fault);
        assert_eq!(sim.step(), Step::Polled);
    }
    finish(&mut sim);
}

#[test]
fn crash_clears_timers_sockets_and_task_memory() {
    let mut sim = Simulation::new(0);
    let rt = sim.runtime();
    let worker = rt.clone();
    let process_only = Arc::new(0);
    let weak = Arc::downgrade(&process_only);
    let join = rt.spawn(async move {
        let _process_only = process_only;
        let address = "127.0.0.1:1234".parse().unwrap();
        let mut listener = worker.listen_tcp(address).await.unwrap();
        let mut send = worker.connect_tcp(address).await.unwrap();
        let (_recv, _) = listener.accept().await.unwrap();
        yield_now().await;
        write(&mut send, b"lost").await.unwrap();
        worker.sleep(Duration::from_secs(60)).await;
        panic!("old timer fired");
    });
    assert_eq!(sim.step(), Step::Polled);
    sim.fault_next_write(SocketFault::Delay(Duration::from_secs(30)));
    assert_eq!(sim.step(), Step::Polled);
    sim.crash_and_restart(move |rt| async move {
        assert!(weak.upgrade().is_none());
        assert_eq!(join.join().await, Err(braid_rt::JoinError));
        let address = "127.0.0.1:1234".parse().unwrap();
        assert!(matches!(rt.connect_tcp(address).await, Err(e) if e.kind() == ErrorKind::ConnectionRefused));
        let _listener = rt.listen_tcp(address).await.unwrap();
    });
    finish(&mut sim);
    assert_eq!(rt.monotonic_micros(), 0);
}
