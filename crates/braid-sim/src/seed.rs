/// Stable, noncryptographic workload generator, independent of the
/// executor's scheduling and the shell's injected entropy streams.
pub struct Seed(u64);

impl Seed {
    /// Starts generating actions from the given simulation seed.
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0xa076_1d64_78bd_642f)
    }

    /// Draws the next workload choice using SplitMix64.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
}
