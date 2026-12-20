//! Runs the shared M0 database contract against SQLite.

use braid_db::conformance::{self, TestClock};
use braid_db_mem::MemDb;
use braid_db_sqlite::SqliteDb;
use rt_tokio::{Executor, TokioRuntime};
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(unix)]
#[path = "support/conformance_crash.rs"]
mod crash;

struct Fixture {
    rt: TokioRuntime,
    directory: tempfile::TempDir,
    next: AtomicUsize,
}

impl Fixture {
    fn new(executor: &Executor) -> Self {
        #[cfg(unix)]
        crash::install();
        Self {
            rt: executor.handle(),
            directory: tempfile::tempdir().unwrap(),
            next: AtomicUsize::new(0),
        }
    }

    async fn open(&self, clock: TestClock) -> SqliteDb {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let directory = self.directory.path().join(id.to_string());
        let db = SqliteDb::open_with_clock(&self.rt, &directory, clock)
            .await
            .unwrap();
        #[cfg(unix)]
        crash::assert_wrapped(&directory);
        db
    }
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
    let fixture = Fixture::new(&executor);
    for seed in seeds() {
        executor.block_on(conformance::pbt_m0_operations(
            &fixture.rt,
            async |clock| fixture.open(clock).await,
            async |clock| MemDb::new(clock),
            seed,
        ));
    }
}

#[test]
fn concurrent_m0_operations() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    for seed in seeds() {
        executor.block_on(conformance::concurrent_m0_operations(
            &fixture.rt,
            async |clock| fixture.open(clock).await,
            seed,
        ));
    }
}

#[test]
fn op_6_flag_snapshots() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::op_6_flag_snapshots(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn outbox_delivery_storage() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::outbox_delivery_storage(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn ad_5_concurrent_totp_step() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::ad_5_concurrent_totp_step(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn ad_5_concurrent_recovery_code() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::ad_5_concurrent_recovery_code(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn ad_5_competing_passkey_challenge() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::ad_5_competing_passkey_challenge(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn ad_5_concurrent_invite() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::ad_5_concurrent_invite(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn pending_password_sign_in() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::pending_password_sign_in(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn pending_password_expired_key_reuse() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::pending_password_expired_key_reuse(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn pending_password_expired_revocation() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::pending_password_expired_revocation(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn wa_5_credential_lifecycle() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::wa_5_credential_lifecycle(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn wa_5_enrollment_session_recheck() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::wa_5_enrollment_session_recheck(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn wa_5_web_session_lifecycle() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::wa_5_web_session_lifecycle(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn ad_5_revoke_races_with_redemption() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::ad_5_revoke_races_with_redemption(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn record_password_denial() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::record_password_denial(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn wa_5_pending_completion_checks() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::wa_5_pending_completion_checks(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn ad_5_pending_completion_races() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::ad_5_pending_completion_races(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn m0_privileged_operations_audit() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::m0_privileged_operations_audit(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}

#[test]
fn d47_password_lockout_audit() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    executor.block_on(conformance::d47_password_lockout_audit(
        &fixture.rt,
        async |clock| fixture.open(clock).await,
    ));
}
