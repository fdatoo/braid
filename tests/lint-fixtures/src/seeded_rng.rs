// Seeded RNG and caller-supplied RNG inputs do not need ambient entropy.
pub fn seeded_08() -> u32 {
    use rand08::{RngCore, SeedableRng};
    let mut source = rand08::rngs::StdRng::seed_from_u64(7);
    let mut rng = rand08::rngs::StdRng::from_rng(&mut source).unwrap();
    rng.next_u32()
}

pub fn seeded_09() -> u32 {
    use rand::{RngCore, SeedableRng};
    let mut source = rand::rngs::StdRng::seed_from_u64(7);
    let mut rng = rand::rngs::StdRng::try_from_rng(&mut source).unwrap();
    rng.next_u32()
}

pub fn seeded_010() -> u32 {
    use rand010::{Rng, SeedableRng};
    let mut source = rand010::rngs::StdRng::seed_from_u64(7);
    let mut rng = rand010::rngs::StdRng::from_rng(&mut source);
    rng.next_u32()
}

// Documentation can mention OsRng, and string literals like "SysRng" are data.
pub const RNG_NAMES: &str = r#"OsRng and SysRng"#;
