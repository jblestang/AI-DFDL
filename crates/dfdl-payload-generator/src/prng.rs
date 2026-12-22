//! Deterministic, zero-dependency pseudo-random generator for reproducible payload generation.
//!
//! Implements a 64-bit SplitMix64 state transition and finalizer conforming to strict no-panic,
//! overflow-safe integer arithmetic (`wrapping_*`, `saturating_*`, `checked_*`, and `abs_diff`).
//!
//! # Architecture & Invariants
//! - [`FastPrng`] holds a single `u64` internal counter stepped by the 64-bit golden-ratio odd
//!   constant (`0x9E37_79B9_7F4A_7C15`), ensuring a full `2^64` period before output mixing.
//! - Multi-byte serialization in [`FastPrng::fill_bytes`] uses explicit little-endian encoding so
//!   generated DFDL test payloads are bit-for-bit identical across host architectures.
//! - All range, slice, and probability helpers avoid panics on empty inputs, inverted bounds
//!   (`min > max`), and full-width intervals (`0..=u64::MAX`, `i64::MIN..=i64::MAX`).
//!
//! # Normative References
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (binary integer domains)
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (expression/value generation context)

/// Deterministic 64-bit pseudo-random number generator based on SplitMix64.
///
/// Designed for reproducible synthetic DFDL payload and test-corpus generation where speed,
/// zero external dependencies, and strict panic-freedom are required. Not suitable for
/// cryptographic use.
// Intentionally NOT `Copy` so callers must pass `&mut FastPrng` and advance PRNG state (`AUD-017`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastPrng {
    /// Internal 64-bit Weyl-sequence counter updated on every [`FastPrng::next_u64`] step.
    state: u64,
}

impl Default for FastPrng {
    /// Returns a [`FastPrng`] initialized with the fixed non-zero default seed
    /// `0x853C_49E6_748F_EA9B`.
    fn default() -> Self {
        Self::new(0x853C_49E6_748F_EA9Bu64)
    }
}

impl FastPrng {
    /// Creates a new [`FastPrng`] from a 64-bit seed.
    ///
    /// Substitutes a fixed non-zero seed when `seed == 0` and advances the generator once so
    /// small sequential seeds (`0`, `1`, `2`, ...) yield well-decorrelated initial outputs.
    ///
    /// # Arguments
    /// * `seed` - Caller-supplied 64-bit seed; `0` maps to `0x853C_49E6_748F_EA9B`.
    ///
    /// # Returns
    /// A warmed-up [`FastPrng`] ready for deterministic sampling.
    pub fn new(seed: u64) -> Self {
        // Normalize seed 0 to the default constant so callers passing 0 get a non-trivial state.
        let initial = if seed == 0 {
            0x853C_49E6_748F_EA9Bu64
        } else {
            seed
        };
        let mut prng = Self { state: initial };
        // Warm up the SplitMix64 state once to diffuse low-entropy seed bits.
        let _ = prng.next_u64();
        prng
    }

    /// Generates the next pseudorandom 64-bit unsigned integer using a SplitMix64 step.
    ///
    /// # Returns
    /// A 64-bit unsigned integer uniformly distributed across `0..=u64::MAX`.
    pub fn next_u64(&mut self) -> u64 {
        // Advance the Weyl sequence by the odd 64-bit golden-ratio constant (`2^64 / phi`).
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15u64);
        let mut z = self.state;
        // Apply Stafford variant 13 SplitMix64 bijective avalanche mixing rounds.
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9u64);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EBu64);
        // Final right-shift XOR completes full-width bit diffusion.
        z ^ (z >> 31)
    }

    /// Generates the next pseudorandom 32-bit unsigned integer.
    ///
    /// Extracts the upper 32 bits of [`Self::next_u64`] because high-order SplitMix64 bits
    /// exhibit stronger statistical avalanche properties than the lowest bits.
    ///
    /// # Returns
    /// A 32-bit unsigned integer in `0..=u32::MAX`.
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Generates an unsigned 64-bit integer in the closed interval `[min, max]`.
    ///
    /// # Arguments
    /// * `min` - Inclusive lower bound.
    /// * `max` - Inclusive upper bound.
    ///
    /// # Returns
    /// A pseudorandom value in `[min, max]`, or `min` if `min >= max`. When the interval covers
    /// the entire `u64` range (`0..=u64::MAX`), `span + 1` overflows `u64` and raw
    /// [`Self::next_u64`] is returned directly.
    pub fn next_range_u64(&mut self, min: u64, max: u64) -> u64 {
        // Degenerate or inverted interval: return `min` without advancing the PRNG.
        if min >= max {
            return min;
        }
        let span = max.saturating_sub(min);
        // `span + 1` overflows only for `0..=u64::MAX`, which equals the raw `u64` domain.
        let Some(width) = span.checked_add(1) else {
            return self.next_u64();
        };
        let offset = self.next_u64().checked_rem(width).unwrap_or(0);
        min.saturating_add(offset)
    }

    /// Generates a signed 64-bit integer in the closed interval `[min, max]`.
    ///
    /// Uses `abs_diff` and `wrapping_add_unsigned` so intervals spanning across zero (including
    /// `i64::MIN..=i64::MAX`) never trigger signed subtraction or addition overflow.
    ///
    /// # Arguments
    /// * `min` - Inclusive signed lower bound.
    /// * `max` - Inclusive signed upper bound.
    ///
    /// # Returns
    /// A pseudorandom value in `[min, max]`, or `min` if `min >= max`.
    pub fn next_range_i64(&mut self, min: i64, max: i64) -> i64 {
        // Degenerate or inverted interval: return `min` without advancing the PRNG.
        if min >= max {
            return min;
        }
        // Unsigned distance between `min` and `max` avoids signed overflow across `0`.
        let span = max.abs_diff(min);
        // `span + 1` overflows only for `i64::MIN..=i64::MAX`; reinterpret raw bits as `i64`.
        let Some(width) = span.checked_add(1) else {
            return self.next_u64() as i64;
        };
        let offset = self.next_u64().checked_rem(width).unwrap_or(0);
        min.wrapping_add_unsigned(offset)
    }

    /// Fills `dest` with deterministic pseudorandom bytes.
    ///
    /// Writes 8 bytes at a time in little-endian order using [`Self::next_u64`], then consumes one
    /// final `u64` if `dest.len()` is not a multiple of 8.
    ///
    /// # Arguments
    /// * `dest` - Mutable byte slice to overwrite with pseudorandom octets.
    pub fn fill_bytes(&mut self, dest: &mut [u8]) {
        // Fill aligned 8-byte blocks directly from little-endian 64-bit words.
        let (chunks, remainder) = dest.as_chunks_mut::<8>();
        for chunk in chunks {
            let val = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&val);
        }
        // Copy any trailing 1..=7 bytes from one additional 64-bit draw.
        if !remainder.is_empty() {
            let val = self.next_u64().to_le_bytes();
            for (dest_byte, src_byte) in remainder.iter_mut().zip(val.iter()) {
                *dest_byte = *src_byte;
            }
        }
    }

    /// Returns a boolean that is `true` with approximate probability `p`.
    ///
    /// # Arguments
    /// * `p` - Probability in `[0.0, 1.0]`. Values `<= 0.0` always return `false`; values
    ///   `>= 1.0` always return `true`; `NaN` evaluates the threshold to `0` and returns `false`.
    ///
    /// # Returns
    /// `true` if a uniform `u32` draw falls strictly below `p * u32::MAX`.
    pub fn gen_bool(&mut self, p: f64) -> bool {
        if p <= 0.0 {
            false
        } else if p >= 1.0 {
            true
        } else {
            // Scale probability into `[0, u32::MAX]` and compare against a 32-bit draw.
            let threshold = (p * f64::from(u32::MAX)) as u32;
            self.next_u32() < threshold
        }
    }

    /// Selects a single element uniformly at random from `slice`.
    ///
    /// # Arguments
    /// * `slice` - Candidate items to sample from.
    ///
    /// # Returns
    /// `Some(&T)` referencing the chosen element, or `None` if `slice` is empty.
    pub fn choose<'a, T>(&mut self, slice: &'a [T]) -> Option<&'a T> {
        let len = u64::try_from(slice.len()).ok()?;
        // `checked_rem(0)` yields `None`, safely short-circuiting empty slices without panicking.
        let idx = self
            .next_u64()
            .checked_rem(len)
            .and_then(|v| usize::try_from(v).ok())?;
        slice.get(idx)
    }
}

/// Unit tests verifying overflow safety, degenerate bounds, and empty-slice handling.
#[cfg(test)]
mod tests {
    use super::FastPrng;

    /// Verifies that extreme signed/unsigned bounds, inverted ranges, and empty slices
    /// execute cleanly without arithmetic overflow or out-of-bounds panics.
    #[test]
    fn test_range_bounds_and_empty_choose_no_panic() {
        // Arrange: seed a deterministic generator.
        let mut prng = FastPrng::new(42);
        // Act & Assert: exercise full `i64`/`u64` widths and near-overflow ranges repeatedly.
        for _ in 0..64 {
            let full_i = prng.next_range_i64(i64::MIN, i64::MAX);
            let wide_i = prng.next_range_i64(-10, i64::MAX);
            assert!(wide_i >= -10, "value {wide_i} fell below min -10");
            let full_u = prng.next_range_u64(0, u64::MAX);
            let _ = (full_i, full_u);
        }
        // Assert: equal (`min == max`) and inverted (`min > max`) bounds collapse to `min`.
        assert_eq!(prng.next_range_i64(5, 5), 5);
        assert_eq!(prng.next_range_i64(9, 5), 9);
        assert_eq!(prng.next_range_u64(7, 7), 7);
        assert_eq!(prng.next_range_u64(10, 7), 10);
        // Assert: choosing from an empty slice returns `None`.
        let empty: [u8; 0] = [];
        assert_eq!(prng.choose(&empty), None);
    }
}
