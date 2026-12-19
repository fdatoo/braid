use subtle::ConstantTimeEq;

/// Opaque secret bytes with a fixed, public length.
///
/// Compare secrets with [`Secret::ct_eq`], not ordinary equality.
///
/// ```compile_fail,E0369
/// use braid_types::Secret;
/// let _ = Secret::new([1; 32]) == Secret::new([2; 32]);
/// ```
///
/// ```compile_fail,E0277
/// format!("{:?}", braid_types::Secret::new([1; 32]));
/// ```
///
/// ```compile_fail,E0277
/// format!("{}", braid_types::Secret::new([1; 32]));
/// ```
pub struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Secret<N> {
    /// Wrap the bytes without exposing them through formatting.
    pub fn new(bytes: [u8; N]) -> Self {
        Self(bytes)
    }

    /// Compare fixed-length secrets with no early exit on differing bytes.
    pub fn ct_eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

#[test]
fn compares_every_byte() {
    let secret = Secret::new([0; 32]);
    assert!(secret.ct_eq(&Secret::new([0; 32])));
    for i in 0..32 {
        let mut different = [0; 32];
        different[i] = 1;
        assert!(!secret.ct_eq(&Secret::new(different)));
    }
}
