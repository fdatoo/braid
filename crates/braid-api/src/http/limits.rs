use crate::{RateLimit, RetryActor};
use braid_rt::Clock;
use braid_types::Actor;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    num::{NonZeroU16, NonZeroU32},
    sync::Mutex,
};

const MINUTE_MICROS: u128 = 60_000_000;
const SECOND_MICROS: u128 = 1_000_000;

/// Token bucket settings. A request costs one token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketPolicy {
    /// Maximum number of tokens a bucket can accumulate.
    pub burst: NonZeroU32,
    /// Tokens added per minute, replenished continuously.
    pub per_minute: NonZeroU32,
}

impl BucketPolicy {
    /// Set the burst capacity and refill rate.
    pub const fn new(burst: NonZeroU32, per_minute: NonZeroU32) -> Self {
        Self { burst, per_minute }
    }
}

/// Per-listener HTTP limits. All buckets start full and reset on restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimits {
    /// Maximum tracked keys in each independent class and identity pool.
    pub max_keys_per_pool: NonZeroU16,
    /// Unauthenticated requests on ordinary API routes, including rejected credentials.
    pub anonymous: BucketPolicy,
    /// Infrastructure probes.
    pub health: BucketPolicy,
    /// Authenticated reads.
    pub read: BucketPolicy,
    /// Other authenticated API operations.
    pub standard: BucketPolicy,
    /// Instance setup requests.
    pub setup: BucketPolicy,
    /// Sign-in requests, independent of password verifier limits.
    pub sign_in: BucketPolicy,
}

impl Default for RateLimits {
    fn default() -> Self {
        let policy = |burst, per_minute| {
            BucketPolicy::new(
                NonZeroU32::new(burst).unwrap(),
                NonZeroU32::new(per_minute).unwrap(),
            )
        };
        Self {
            max_keys_per_pool: NonZeroU16::new(4096).unwrap(),
            anonymous: policy(12, 60),
            health: policy(60, 600),
            read: policy(120, 1200),
            standard: policy(30, 120),
            setup: policy(4, 8),
            sign_in: policy(6, 12),
        }
    }
}

/// Seconds to wait, rounded up for HTTP Retry-After.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RetryAfter(pub(super) u128);

pub(super) struct Limiter(Mutex<Pools>);

impl Limiter {
    pub(super) fn new(limits: RateLimits) -> Self {
        let max_keys = usize::from(limits.max_keys_per_pool.get());
        Self(Mutex::new(Pools {
            anonymous: Pool::new(limits.anonymous, max_keys),
            health: ByIdentity::new(limits.health, max_keys),
            read: Pool::new(limits.read, max_keys),
            standard: Pool::new(limits.standard, max_keys),
            setup: ByIdentity::new(limits.setup, max_keys),
            sign_in: ByIdentity::new(limits.sign_in, max_keys),
        }))
    }

    pub(super) fn before_verify(
        &self,
        class: RateLimit,
        peer: IpAddr,
        clock: &impl Clock,
    ) -> Result<(), RetryAfter> {
        let select: fn(&mut Pools) -> &mut Pool<IpAddr> = match class {
            RateLimit::Setup => |pools| &mut pools.setup.addresses,
            RateLimit::SignIn => |pools| &mut pools.sign_in.addresses,
            RateLimit::Health | RateLimit::Read | RateLimit::Standard => return Ok(()),
        };
        let mut pools = self.0.lock().expect("HTTP limiter lock poisoned");
        select(&mut pools).charge(peer.to_canonical(), clock.monotonic_micros())
    }

    pub(super) fn after_verify(
        &self,
        class: RateLimit,
        peer: IpAddr,
        actor: &Actor,
        clock: &impl Clock,
    ) -> Result<(), RetryAfter> {
        let mut pools = self.0.lock().expect("HTTP limiter lock poisoned");
        let now = clock.monotonic_micros();
        if let Some(actor) = RetryActor::authenticated(actor) {
            let pool = match class {
                RateLimit::Health => &mut pools.health.actors,
                RateLimit::Read => &mut pools.read,
                RateLimit::Standard => &mut pools.standard,
                RateLimit::Setup => &mut pools.setup.actors,
                RateLimit::SignIn => &mut pools.sign_in.actors,
            };
            pool.charge(actor, now)
        } else {
            let pool = match class {
                RateLimit::Health => &mut pools.health.addresses,
                RateLimit::Read | RateLimit::Standard => &mut pools.anonymous,
                // Already charged before verification.
                RateLimit::Setup | RateLimit::SignIn => return Ok(()),
            };
            pool.charge(peer.to_canonical(), now)
        }
    }
}

struct Pools {
    anonymous: Pool<IpAddr>,
    health: ByIdentity,
    read: Pool<RetryActor>,
    standard: Pool<RetryActor>,
    setup: ByIdentity,
    sign_in: ByIdentity,
}

struct ByIdentity {
    actors: Pool<RetryActor>,
    addresses: Pool<IpAddr>,
}

impl ByIdentity {
    fn new(policy: BucketPolicy, max_keys: usize) -> Self {
        Self {
            actors: Pool::new(policy, max_keys),
            addresses: Pool::new(policy, max_keys),
        }
    }
}

struct Pool<K> {
    policy: BucketPolicy,
    max_keys: usize,
    full_at: BTreeMap<K, u128>,
    // One entry per key. At capacity a new key can replace only a full
    // bucket, so churn neither forgives debt nor requires scanning the pool.
    refill_order: BTreeSet<(u128, K)>,
}

impl<K: Ord + Copy> Pool<K> {
    fn new(policy: BucketPolicy, max_keys: usize) -> Self {
        Self {
            policy,
            max_keys,
            full_at: BTreeMap::new(),
            refill_order: BTreeSet::new(),
        }
    }

    fn charge(&mut self, key: K, now_micros: u64) -> Result<(), RetryAfter> {
        let rate = u128::from(self.policy.per_minute.get());
        // Measure time in units of 1/rate microseconds so a token always
        // takes MINUTE_MICROS units to refill, without rounding the rate.
        let now = u128::from(now_micros) * rate;
        let previous = self.full_at.get(&key).copied();
        let next = now.max(previous.unwrap_or(now)) + MINUTE_MICROS;
        let deadline = now + u128::from(self.policy.burst.get()) * MINUTE_MICROS;
        let wait = |units: u128| RetryAfter(units.div_ceil(rate * SECOND_MICROS));
        if next > deadline {
            return Err(wait(next - deadline));
        }
        if let Some(previous) = previous {
            self.refill_order.remove(&(previous, key));
        } else if self.full_at.len() == self.max_keys {
            let &(first_full, first_key) = self
                .refill_order
                .first()
                .expect("a full pool has at least one indexed bucket");
            if first_full > now {
                return Err(wait(first_full - now));
            }
            self.refill_order.pop_first();
            self.full_at.remove(&first_key);
        }
        self.full_at.insert(key, next);
        self.refill_order.insert((next, key));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn policy(burst: u32, per_minute: u32) -> BucketPolicy {
        BucketPolicy::new(
            NonZeroU32::new(burst).unwrap(),
            NonZeroU32::new(per_minute).unwrap(),
        )
    }

    proptest! {
        #[test]
        fn token_bucket_matches_credit_model(
            burst in 1..10u32,
            rate in 1..180u32,
            requests in prop::collection::vec((0..4usize, 0..700_000u64), 1..300),
        ) {
            let mut pool = Pool::new(policy(burst, rate), 4);
            let capacity = u128::from(burst) * 60_000_000;
            let mut credits = [capacity; 4];
            let mut now = 0;
            for (key, elapsed) in requests {
                now += elapsed;
                for credit in &mut credits {
                    *credit = capacity.min(*credit + u128::from(elapsed) * u128::from(rate));
                }
                let expected = if credits[key] >= 60_000_000 {
                    credits[key] -= 60_000_000;
                    Ok(())
                } else {
                    Err(RetryAfter(
                        (60_000_000 - credits[key]).div_ceil(u128::from(rate) * 1_000_000)
                    ))
                };
                prop_assert_eq!(pool.charge(key, now), expected);
            }
        }
    }

    #[test]
    fn op_1_churn_does_not_reset_active_buckets_or_grow_indexes() {
        let mut pool = Pool::new(policy(2, 60), 32);
        for key in 0..32 {
            assert_eq!(pool.charge(key, 0), Ok(()));
        }
        assert_eq!(pool.charge(0, 0), Ok(()));
        for key in 32..100_000 {
            assert_eq!(pool.charge(key, 999_999), Err(RetryAfter(1)));
        }
        assert_eq!(pool.charge(0, 999_999), Err(RetryAfter(1)));
        assert_eq!(pool.charge(32, 1_000_000), Ok(()));
        assert_eq!(pool.charge(0, 1_000_000), Ok(()));
        assert_eq!(pool.charge(0, 1_000_000), Err(RetryAfter(1)));
        for key in 33..100_000 {
            assert_eq!(pool.charge(key, 2_000_000 + key * 1_000_000), Ok(()));
        }
        assert_eq!(pool.full_at.len(), 32);
        assert_eq!(pool.refill_order.len(), 32);
    }

    #[test]
    fn burst_and_time_bounds_do_not_overflow() {
        let mut pool = Pool::new(BucketPolicy::new(NonZeroU32::MAX, NonZeroU32::MAX), 1);
        assert_eq!(pool.charge(0, u64::MAX), Ok(()));
        assert_eq!(pool.charge(1, u64::MAX), Err(RetryAfter(1)));
        let mut pool = Pool::new(policy(1, 77), 1);
        assert_eq!(pool.charge(0, 0), Ok(()));
        assert_eq!(pool.charge(0, 779_220), Err(RetryAfter(1)));
        assert_eq!(pool.charge(0, 779_221), Ok(()));
    }
}
