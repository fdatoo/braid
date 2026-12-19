pub fn rand_08() {
    use rand08::RngCore;
    let _ = rand08::rngs::OsRng.next_u32(); // rng-value OsRng
}

pub fn rand_09() {
    use rand::{SeedableRng, TryRngCore};
    let _ = rand::rngs::OsRng.try_next_u32(); // rng-value OsRng
    let _ = rand::rngs::StdRng::try_from_rng(&mut rand::rngs::OsRng); // rng-value OsRng
}

pub fn renamed() {
    use rand::TryRngCore;
    use rand::rngs::OsRng as Entropy; // rng-value OsRng
    let _ = Entropy.try_next_u64();
}

pub fn rand_010() {
    use rand010::{TryRng, rngs::*};
    let _ = r#SysRng.try_next_u32(); // rng-value SysRng
}
