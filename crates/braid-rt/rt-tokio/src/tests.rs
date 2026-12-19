use super::*;
use braid_rt::{JoinError, oneshot};

#[test]
fn unix_microseconds_are_signed_and_floored() {
    let cases = [(0, 0), (1_234_567, 1_234), (-1, -1), (-1_234_567, -1_235)];
    for (nanos, micros) in cases {
        let offset = Duration::from_nanos(i64::unsigned_abs(nanos));
        let time = if nanos >= 0 {
            UNIX_EPOCH + offset
        } else {
            UNIX_EPOCH - offset
        };
        assert_eq!(unix_timestamp(time).as_unix_micros(), micros);
    }
}

#[test]
fn entropy_fills_buffers_from_the_os() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    rt.fill_bytes(&mut []).unwrap();
    let mut bytes = [0; 64];
    rt.fill_bytes(&mut bytes).unwrap();
    assert_ne!(bytes, [0; 64]);
}

#[test]
fn live_handles_do_not_keep_the_executor_running() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let (started, waiting) = oneshot::channel();
    let task = rt.spawn(async {
        started.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    executor.block_on(waiting).unwrap();
    drop(executor);

    let observer = Executor::new().unwrap();
    assert_eq!(observer.block_on(task.join()), Err(JoinError));
    drop(rt);
}

#[cfg(unix)]
#[test]
fn exclusive_create_leaves_a_dangling_symlink_alone() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("missing");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let result = executor.block_on(rt.create_file(&link));
    assert_eq!(
        result.err().map(|err| err.kind()),
        Some(io::ErrorKind::AlreadyExists)
    );
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    assert!(!target.try_exists().unwrap());
}
