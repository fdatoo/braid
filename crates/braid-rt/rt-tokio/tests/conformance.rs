//! Runs the runtime contract against the production executor and live I/O.

use braid_rt::conformance;
use rt_tokio::Executor;

#[test]
fn production_runtime_conformance() {
    let root = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::run(executor.handle(), root.path()));
    root.close().unwrap();
}
