//! Runs the shared database suite against the in-memory adapter.

use braid_db::conformance::{self, TestClock};
use braid_db_mem::MemDb;
use braid_rt::Runtime;
use rt_sim::{Simulation, Step};
use rt_tokio::Executor;

async fn open(clock: TestClock) -> MemDb {
    MemDb::new(clock)
}

fn seeds() -> Vec<u64> {
    match std::env::var("BRAID_SEED") {
        Ok(seed) => vec![
            seed.parse()
                .expect("BRAID_SEED must be an unsigned integer"),
        ],
        Err(std::env::VarError::NotPresent) => vec![0, 1, 7, 42, 43, 97, 170, u64::MAX],
        Err(error) => panic!("invalid BRAID_SEED: {error}"),
    }
}

#[test]
fn pbt_m0_operations() {
    let executor = Executor::new().unwrap();
    for seed in seeds() {
        executor.block_on(conformance::pbt_m0_operations(
            &executor.handle(),
            open,
            open,
            seed,
        ));
    }
}

#[test]
fn concurrent_m0_operations() {
    let executor = Executor::new().unwrap();
    for seed in seeds() {
        executor.block_on(conformance::concurrent_m0_operations(
            &executor.handle(),
            open,
            seed,
        ));
    }
}

#[test]
fn op_6_flag_snapshots() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::op_6_flag_snapshots(&executor.handle(), open));
}

#[test]
fn outbox_delivery_storage() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::outbox_delivery_storage(
        &executor.handle(),
        open,
    ));
}

#[test]
fn ad_5_simulated_m0_interleavings() {
    for seed in seeds() {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        rt.clone().spawn_detached(async move {
            conformance::concurrent_m0_operations(&rt, open, seed).await;
            conformance::ad_5_concurrent_totp_step(&rt, open).await;
            conformance::ad_5_concurrent_recovery_code(&rt, open).await;
            conformance::ad_5_concurrent_invite(&rt, open).await;
            conformance::ad_5_competing_passkey_challenge(&rt, open).await;
            conformance::ad_5_revoke_races_with_redemption(&rt, open).await;
            conformance::ad_5_pending_completion_races(&rt, open).await;
        });
        let outcome = (0..1_000)
            .map(|_| sim.step())
            .find(|step| matches!(step, Step::Complete | Step::Stalled));
        assert_eq!(outcome, Some(Step::Complete), "seed {seed}");
    }
}

#[test]
fn wa_5_pending_completion_checks() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::wa_5_pending_completion_checks(
        &executor.handle(),
        open,
    ));
}

#[test]
fn ad_5_pending_completion_races() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::ad_5_pending_completion_races(
        &executor.handle(),
        open,
    ));
}

#[test]
fn ad_5_concurrent_totp_step() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::ad_5_concurrent_totp_step(
        &executor.handle(),
        open,
    ));
}

#[test]
fn ad_5_concurrent_recovery_code() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::ad_5_concurrent_recovery_code(
        &executor.handle(),
        open,
    ));
}

#[test]
fn ad_5_concurrent_invite() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::ad_5_concurrent_invite(
        &executor.handle(),
        open,
    ));
}

#[test]
fn pending_password_sign_in() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::pending_password_sign_in(
        &executor.handle(),
        open,
    ));
}

#[test]
fn pending_password_expired_key_reuse() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::pending_password_expired_key_reuse(
        &executor.handle(),
        open,
    ));
}

#[test]
fn pending_password_expired_revocation() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::pending_password_expired_revocation(
        &executor.handle(),
        open,
    ));
}

#[test]
fn wa_5_credential_lifecycle() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::wa_5_credential_lifecycle(
        &executor.handle(),
        open,
    ));
}

#[test]
fn wa_5_enrollment_session_recheck() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::wa_5_enrollment_session_recheck(
        &executor.handle(),
        open,
    ));
}

#[test]
fn wa_5_web_session_lifecycle() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::wa_5_web_session_lifecycle(
        &executor.handle(),
        open,
    ));
}

#[test]
fn ad_5_revoke_races_with_redemption() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::ad_5_revoke_races_with_redemption(
        &executor.handle(),
        open,
    ));
}

#[test]
fn record_password_denial() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::record_password_denial(
        &executor.handle(),
        open,
    ));
}

#[test]
fn m0_privileged_operations_audit() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::m0_privileged_operations_audit(
        &executor.handle(),
        open,
    ));
}

#[test]
fn d47_password_lockout_audit() {
    let executor = Executor::new().unwrap();
    executor.block_on(conformance::d47_password_lockout_audit(
        &executor.handle(),
        open,
    ));
}
