//! Runs the shared runtime contract against the deterministic driver.

use braid_rt::{Runtime, conformance};
use rt_sim::{Simulation, Step};
use std::path::Path;

#[test]
fn sim_runtime_conformance() {
    for seed in [0, 1, 42, 43, u64::MAX] {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        let worker = rt.clone();
        rt.spawn_detached(async move {
            let root = Path::new("/scratch");
            worker.create_dir_all(root).await.unwrap();
            conformance::run(worker, root).await;
        });
        let outcome = (0..200)
            .map(|_| sim.step())
            .find(|step| matches!(step, Step::Complete | Step::Stalled));
        assert_eq!(
            outcome,
            Some(Step::Complete),
            "seed {seed}\n{}",
            sim.trace()
        );
    }
}
