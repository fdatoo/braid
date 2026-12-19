use braid_db::LoginKey;
use std::{collections::BTreeMap, net::IpAddr};

const WINDOW_MICROS: u64 = 60_000_000;
const SOURCE_BUDGET: u8 = 8;
const ACCOUNT_BUDGET: u8 = 24;
const MAX_KEYS: usize = 4096;

/// Prehash admission is process-local. It does not replace the durable pair
/// pause. Both windows align to the monotonic clock so one source cannot
/// spend a whole account budget, even by alternating login aliases.
#[derive(Default)]
pub(super) struct PrehashLimits {
    addresses: Window<IpAddr>,
    accounts: Window<LoginKey>,
}

impl PrehashLimits {
    /// Charge before either account lookup or password hashing.
    pub(super) fn admit_source(&mut self, source: IpAddr, now: u64) -> bool {
        self.addresses
            .charge(source.to_canonical(), now, SOURCE_BUDGET)
    }

    /// Charge the canonical username for a known account (including aliases)
    /// or the normalized presented login for an unknown account.
    pub(super) fn admit_account(&mut self, key: LoginKey, now: u64) -> bool {
        self.accounts.charge(key, now, ACCOUNT_BUDGET)
    }
}

struct Window<K> {
    epoch: u64,
    used: BTreeMap<K, u8>,
}

impl<K> Default for Window<K> {
    fn default() -> Self {
        Self {
            epoch: 0,
            used: BTreeMap::new(),
        }
    }
}

impl<K: Ord> Window<K> {
    fn charge(&mut self, key: K, now: u64, budget: u8) -> bool {
        use std::collections::btree_map::Entry;

        let epoch = now / WINDOW_MICROS;
        if epoch < self.epoch {
            return false;
        }
        if epoch > self.epoch {
            self.used.clear();
            self.epoch = epoch;
        }
        let has_room = self.used.len() < MAX_KEYS;
        match self.used.entry(key) {
            Entry::Occupied(mut entry) if *entry.get() < budget => {
                *entry.get_mut() += 1;
                true
            }
            Entry::Vacant(entry) if has_room => {
                entry.insert(1);
                true
            }
            // Never evict an active bucket to admit a new key. Key churn
            // would otherwise reset an exhausted source's budget.
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_rt::{Clock, Duration, Runtime};
    use proptest::prelude::*;
    use rt_sim::{Simulation, Step};
    use std::net::Ipv4Addr;
    use std::sync::{Arc, Mutex};

    fn source(i: u8) -> IpAddr {
        Ipv4Addr::new(192, 0, 2, i).into()
    }

    proptest! {
        #[test]
        fn d47_distributed_prehash_limits_agree_with_reference(
            requests in prop::collection::vec((0usize..6, 0usize..3, any::<bool>()), 1..256)
        ) {
            let mut limits = PrehashLimits::default();
            let mut accepted_addresses = [0; 6];
            let mut accepted_accounts = [0; 3];
            let mut now = 0;
            for (ip, account, next_minute) in requests {
                if next_minute {
                    accepted_addresses = [0; 6];
                    accepted_accounts = [0; 3];
                    now += 60_000_000;
                }
                let allowed_source = accepted_addresses[ip] < 8;
                prop_assert_eq!(limits.admit_source(source(ip as u8), now), allowed_source);
                if allowed_source {
                    accepted_addresses[ip] += 1;
                    let allowed_account = accepted_accounts[account] < 24;
                    let key = LoginKey::new(&format!("user-{account}")).unwrap();
                    prop_assert_eq!(limits.admit_account(key, now), allowed_account);
                    if allowed_account {
                        accepted_accounts[account] += 1;
                    }
                }
            }
        }
    }

    #[test]
    fn d47_key_churn_does_not_remove_an_exhausted_source() {
        let mut limits = PrehashLimits::default();
        let victim = source(0);
        for _ in 0..8 {
            assert!(limits.admit_source(victim, 0));
        }
        // IPv4-mapped IPv6 and the original IPv4 address share the bucket.
        let IpAddr::V4(v4) = victim else {
            unreachable!()
        };
        assert!(!limits.admit_source(v4.to_ipv6_mapped().into(), 0));
        for n in 0..4095u32 {
            assert!(limits.admit_source(Ipv4Addr::from(n).into(), 0));
        }
        assert!(!limits.admit_source(Ipv4Addr::from(4095).into(), 59_999_999));
        assert!(!limits.admit_source(victim, 59_999_999));
        assert!(limits.admit_source(victim, 60_000_000));
        assert!(limits.admit_source(Ipv4Addr::from(4095).into(), 60_000_000));
    }

    #[test]
    fn dst_d47_distributed_bursts_do_not_consume_next_minute_budget() {
        fn run(seed: u64) -> u64 {
            let mut sim = Simulation::new(seed);
            let clock = sim.runtime();
            let limits = Arc::new(Mutex::new(PrehashLimits::default()));
            let account = LoginKey::new("person").unwrap();
            let times = Arc::new(Mutex::new(Vec::new()));
            for i in 0..48 {
                let (clock, limits, times, account) = (
                    clock.clone(),
                    limits.clone(),
                    times.clone(),
                    account.clone(),
                );
                sim.runtime().spawn_detached(async move {
                    if i >= 32 {
                        clock.sleep(Duration::from_secs(60)).await;
                    }
                    let mut limits = limits.lock().unwrap();
                    let now = clock.monotonic_micros();
                    let admitted =
                        limits.admit_source(source(i), now) && limits.admit_account(account, now);
                    times.lock().unwrap().push((now, admitted));
                });
            }
            for _ in 0..32 {
                assert_eq!(sim.step(), Step::Polled);
            }
            sim.jump_wall(-3_600_000_000);
            for _ in 0..128 {
                match sim.step() {
                    Step::Complete => break,
                    Step::Stalled => panic!("admission workload stalled"),
                    Step::Polled | Step::AdvancedTime => {}
                }
            }
            assert_eq!(sim.step(), Step::Complete);
            let times = times.lock().unwrap();
            assert_eq!(times.len(), 48);
            assert_eq!(times.iter().filter(|&&(t, ok)| t == 0 && ok).count(), 24);
            assert_eq!(
                times
                    .iter()
                    .filter(|&&(t, ok)| t == 60_000_000 && ok)
                    .count(),
                16
            );
            sim.trace_hash()
        }

        for seed in [0, 1, 42] {
            assert_eq!(run(seed), run(seed), "seed {seed}");
        }
    }
}
