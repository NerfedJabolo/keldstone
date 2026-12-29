use uuid::Uuid;

// A UUID v4 has fixed version and variant bits. These byte positions contain
// only random bits from the operating system CSPRNG:
//   0..=5, 7, 9, 10..=15
// Drawing from these positions avoids discarding entropy from the fixed bits.
const RANDOM_BYTE_INDICES: [usize; 14] = [0, 1, 2, 3, 4, 5, 7, 9, 10, 11, 12, 13, 14, 15];

/// Fill `output` with cryptographically random bytes.
///
/// Keldstone's workspace already depends on `uuid`, whose v4 generator draws from
/// the operating system CSPRNG. Using its random byte positions avoids adding a
/// separate RNG dependency.
pub(crate) fn fill_random(output: &mut [u8]) {
    let mut filled = 0;
    while filled < output.len() {
        let uuid = Uuid::new_v4();
        let bytes = uuid.as_bytes();
        for &index in &RANDOM_BYTE_INDICES {
            if filled == output.len() {
                return;
            }
            output[filled] = bytes[index];
            filled += 1;
        }
    }
}

pub(crate) fn random_array<const N: usize>() -> [u8; N] {
    let mut output = [0_u8; N];
    fill_random(&mut output);
    output
}
