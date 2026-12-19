use super::Password;
use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHash as Phc, PasswordHasher, PasswordVerifier, SaltString},
};
use braid_db::PasswordHash;
use braid_rt::Rng;
use std::io;

// Release verifier measurement on Linux arm64, Docker limited to 1 vCPU,
// 512 MiB and no swap. One active flow, n=40 each after warmup: real p95
// 110.983 ms, dummy p95 108.012 ms, cgroup peak 68.1 MiB. This excludes
// DB, TOTP and HTTP work.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 1;
pub(crate) const PASSWORD_SALT_BYTES: usize = 16;
const DIGEST_BYTES: usize = 32;
// A valid work factor and encoding with deliberately fictitious salt and digest.
// Its result is never accepted, even if the submitted password matches.
const DUMMY: &str = "$argon2id$v=19$m=65536,t=3,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Generates the production Argon2id PHC record, with a fresh salt from the
/// injected CSPRNG. This is blocking CPU work; run it outside the async
/// request executor and the database writer.
pub fn hash_password(password: &Password, rng: &impl Rng) -> io::Result<PasswordHash> {
    let mut salt = [0; PASSWORD_SALT_BYTES];
    rng.fill_bytes(&mut salt)?;
    hash_with_salt(password, &salt)
}

pub(crate) fn hash_with_salt(
    password: &Password,
    salt: &[u8; PASSWORD_SALT_BYTES],
) -> io::Result<PasswordHash> {
    let salt = SaltString::encode_b64(salt).expect("16 bytes fit in a PHC salt");
    let hash = profile()
        .hash_password(password.as_bytes(), &salt)
        .map_err(io::Error::other)?;
    Ok(PasswordHash::from_phc(hash.to_string()))
}

/// Runs one production Argon2id verification. An absent or unusable record
/// gets the same work factor and cannot match. Reject nonproduction PHC
/// parameters before invoking Argon2 so a bad row cannot set the work budget.
/// This is blocking CPU work and must run off the async request executor.
pub(super) fn verify_password(password: &Password, record: Option<&PasswordHash>) -> bool {
    let real = record.and_then(usable_record);
    let accepted = real.is_some();
    let hash = real.unwrap_or_else(|| Phc::new(DUMMY).expect("valid dummy PHC record"));
    profile()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
        && accepted
}

fn usable_record(record: &PasswordHash) -> Option<Phc<'_>> {
    let hash = Phc::new(record.as_phc()).ok()?;
    let salt = hash.salt?.decode_b64(&mut [0; 64]).ok()?.len();
    (hash.algorithm == Algorithm::Argon2id.ident()
        && hash.version == Some(u32::from(Version::V0x13))
        && hash.params.iter().count() == 3
        && hash.params.get_decimal("m") == Some(MEMORY_KIB)
        && hash.params.get_decimal("t") == Some(PASSES)
        && hash.params.get_decimal("p") == Some(LANES)
        && salt == PASSWORD_SALT_BYTES
        && hash.hash?.len() == DIGEST_BYTES)
        .then_some(hash)
}

fn profile() -> Argon2<'static> {
    let params = Params::new(MEMORY_KIB, PASSES, LANES, Some(DIGEST_BYTES))
        .expect("valid production Argon2id parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_sim::Simulation;

    #[test]
    fn production_profile_accepts_only_a_matching_password() {
        let rt = Simulation::new(7);
        let rng = rt.runtime();
        let password = Password::new("a secret password".into()).unwrap();
        let wrong = Password::new("wrong".into()).unwrap();
        let first = hash_password(&password, &rng).unwrap();
        let second = hash_password(&password, &rng).unwrap();
        assert_ne!(first.as_phc(), second.as_phc());
        assert!(verify_password(&password, Some(&first)));
        assert!(!verify_password(&wrong, Some(&first)));
        assert!(!verify_password(&password, None));

        let out_of_profile = PasswordHash::from_phc(first.as_phc().replace("m=65536", "m=655360"));
        assert!(usable_record(&out_of_profile).is_none());
        assert!(usable_record(&PasswordHash::from_phc(DUMMY.into())).is_some());
    }

    #[test]
    #[ignore = "run explicitly in a 1 vCPU, 512 MiB Linux container with --release"]
    fn constrained_argon2id_measurement() {
        use braid_rt::Clock;

        let executor = rt_tokio::Executor::new().unwrap();
        let runtime = executor.handle();
        let password = Password::new("measurement password".into()).unwrap();
        let hash = hash_password(&password, &runtime).unwrap();
        let wrong = Password::new("incorrect password".into()).unwrap();
        let mut real = Vec::new();
        let mut dummy = Vec::new();
        for _ in 0..3 {
            assert!(verify_password(&password, Some(&hash)));
            assert!(!verify_password(&wrong, None));
        }
        for _ in 0..40 {
            let started = runtime.monotonic_micros();
            assert!(verify_password(&password, Some(&hash)));
            real.push(runtime.monotonic_micros() - started);
            let started = runtime.monotonic_micros();
            assert!(!verify_password(&wrong, None));
            dummy.push(runtime.monotonic_micros() - started);
        }
        for (class, times) in [("real", &mut real), ("dummy", &mut dummy)] {
            times.sort_unstable();
            let p95 = times[(times.len() * 95).div_ceil(100) - 1];
            println!("{class}: n={}, p95={p95} us", times.len());
        }
    }
}
