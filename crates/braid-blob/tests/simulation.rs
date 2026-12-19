//! Blob store conformance and crash recovery with simulated storage.

mod conformance;

use braid_blob::{BlobStore, FileBlobStore, MemoryBlobStore};
use braid_rt::{JoinError, Runtime, oneshot};
use futures_util::io::Cursor;
use rt_sim::{SimRuntime, Simulation, Step};
use std::{future::ready, io::ErrorKind, path::Path};

const SEED: u64 = 42;
const STEP_LIMIT: usize = 200;

fn quiesce(sim: &mut Simulation) -> Step {
    for _ in 0..STEP_LIMIT {
        let step = sim.step();
        if matches!(step, Step::Complete | Step::Stalled) {
            return step;
        }
    }
    panic!("simulation exceeded the step limit:\n{}", sim.trace());
}

fn finish(sim: &mut Simulation) {
    assert_eq!(quiesce(sim), Step::Complete, "{}", sim.trace());
}

async fn open(rt: SimRuntime) -> FileBlobStore<SimRuntime> {
    FileBlobStore::open(rt, Path::new("/")).await.unwrap()
}

fn open_before_fault(sim: &mut Simulation) -> FileBlobStore<SimRuntime> {
    let rt = sim.runtime();
    let (send, mut receive) = oneshot::channel();
    let worker = rt.clone();
    rt.spawn_detached(async move {
        assert!(send.send(open(worker).await).is_ok());
    });
    finish(sim);
    receive.try_recv().unwrap().unwrap()
}

async fn shared_cases(store: &impl BlobStore) {
    conformance::drop_mid_put(store).await;
    conformance::concurrent_same_put(store).await;
    conformance::ranges_and_delete(store).await;
}

#[test]
fn shared_conformance_on_simulated_runtime() {
    for seed in [0, 1, SEED] {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        let worker = rt.clone();
        rt.spawn_detached(async move {
            let store = open(worker).await;
            shared_cases(&store).await;
        });
        rt.spawn_detached(async {
            shared_cases(&MemoryBlobStore::default()).await;
        });
        finish(&mut sim);
    }
}

fn crash_mid_stream<S, F>(sim: &mut Simulation, store: S, reopen: impl FnOnce(SimRuntime) -> F)
where
    S: BlobStore + 'static,
    F: Future<Output = S> + Send + 'static,
{
    let (reader, mut parked, _resume) = conformance::pause_after_prefix();
    let upload = sim.runtime().spawn(async move { store.put(reader).await });
    assert_eq!(quiesce(sim), Step::Stalled, "{}", sim.trace());
    assert_eq!(parked.try_recv().unwrap(), Some(()));

    sim.crash_and_restart(move |rt| {
        let store = reopen(rt);
        async move {
            assert!(matches!(upload.join().await, Err(JoinError)));
            let store = store.await;
            conformance::no_interrupted_put(&store).await;
            conformance::put_abc(&store).await;
        }
    });
    finish(sim);
}

#[test]
fn file_crash_mid_stream_exposes_no_partial_blob() {
    let mut sim = Simulation::new(SEED);
    let store = open_before_fault(&mut sim);
    crash_mid_stream(&mut sim, store, open);
}

#[test]
fn memory_crash_mid_stream_exposes_no_partial_blob() {
    let mut sim = Simulation::new(SEED);
    let store = MemoryBlobStore::default();
    // The backend is held by the harness; the request and its buffer die with the task.
    crash_mid_stream(&mut sim, store.clone(), |_| ready(store));
}

#[test]
fn crash_at_each_put_boundary_keeps_acknowledged_content() {
    let expected = conformance::ABC.parse().unwrap();
    let prefix = conformance::AB.parse().unwrap();
    // Each attempt crashes one poll later, through the first acknowledgement.
    // Simulated file sync, rename and directory sync yield before taking effect.
    for cut in 0..STEP_LIMIT {
        let mut sim = Simulation::new(SEED);
        let store = open_before_fault(&mut sim);
        let (send, mut receive) = oneshot::channel();
        sim.runtime().spawn_detached(async move {
            let ack = store.put(Cursor::new(b"abc")).await.unwrap();
            send.send(ack).unwrap();
        });
        for _ in 0..cut {
            assert_eq!(sim.step(), Step::Polled, "cut {cut}\n{}", sim.trace());
        }
        let ack = receive.try_recv().unwrap();
        if let Some(hash) = ack {
            assert_eq!(hash, expected);
        }

        sim.crash_and_restart(move |rt| async move {
            let reopened = open(rt).await;
            conformance::absent(&reopened, prefix).await;
            if reopened.stat(expected).await.unwrap().is_some() {
                assert_eq!(
                    conformance::read(&reopened, expected, None).await,
                    b"abc",
                    "partial recovery at cut {cut}"
                );
            } else {
                assert!(ack.is_none(), "acknowledged blob lost at cut {cut}");
                conformance::absent(&reopened, expected).await;
            }
        });
        finish(&mut sim);
        if ack.is_some() {
            return;
        }
    }
    panic!("put never acknowledged within the step limit");
}

fn failed_write_leaves_no_blob(fault: impl FnOnce(&mut Simulation)) {
    let mut sim = Simulation::new(SEED);
    let store = open_before_fault(&mut sim);
    fault(&mut sim);
    sim.runtime().spawn_detached(async move {
        let err = store.put(Cursor::new(b"abc")).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Other);
        conformance::no_interrupted_put(&store).await;
    });
    finish(&mut sim);

    sim.crash_and_restart(|rt| async move {
        let reopened = open(rt).await;
        conformance::no_interrupted_put(&reopened).await;
        conformance::put_abc(&reopened).await;
    });
    finish(&mut sim);
}

#[test]
fn torn_file_write_never_publishes_a_prefix() {
    failed_write_leaves_no_blob(|sim| sim.tear_next_write(2));
}

#[test]
fn failed_file_sync_never_publishes_a_blob() {
    failed_write_leaves_no_blob(Simulation::fail_next_sync);
}

#[test]
fn delete_retry_after_sync_failure_is_durable() {
    let mut sim = Simulation::new(SEED);
    let store = open_before_fault(&mut sim);
    let writer = store.clone();
    sim.runtime().spawn_detached(async move {
        conformance::put_abc(&writer).await;
    });
    finish(&mut sim);

    sim.fail_next_sync();
    let hash = conformance::ABC.parse().unwrap();
    sim.runtime().spawn_detached(async move {
        let err = store.delete(hash).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Other);
        conformance::absent(&store, hash).await;
        store.delete(hash).await.unwrap();
    });
    finish(&mut sim);

    sim.crash_and_restart(move |rt| async move {
        let reopened = open(rt).await;
        conformance::absent(&reopened, hash).await;
    });
    finish(&mut sim);
}
