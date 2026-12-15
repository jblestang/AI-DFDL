//! Deterministic, zero-dependency pseudo-random generator for reproducible payload generation.
//!
//! Implements a 64-bit SplitMix state initializer and XorShift64* generator conforming to
//! strict no-panic, saturating integer operations.
//!
//! Standard reference: [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234).

/// Deterministic pseudo-random number generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastPrng {
    state: u64,
}

impl Default for FastPrng {
    fn default() -> Self {
        Self::new(0x853C_49E6_748F_EA9Bu64)
    }
}

impl FastPrng {
    /// Creates a new PRNG with a 64-bit seed.
    pub fn new(seed: u64) -> Self {
        let initial = if seed == 0 {
            0x853C_49E6_748F_EA9Bu64
        } else {
            seed
        };
        let mut prng = Self { state: initial };
        let _ = prng.next_u64();
        prng
    }

    /// Generates the next pseudorandom 64-bit unsigned integer using SplitMix64 step.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15u64);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9u64);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EBu64);
        z ^ (z >> 31)
    }

    /// Generates the next pseudorandom 32-bit unsigned integer.
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Generates an integer in the closed interval `[min, max]`.
    pub fn next_range_u64(&mut self, min: u64, max: u64) -> u64 {
        if min >= max {
            return min;
        }
        let span = max.saturating_sub(min);
        let Some(width) = span.checked_add(1) else {
            return self.next_u64();
        };
        let offset = self.next_u64().checked_rem(width).unwrap_or(0);
        min.saturating_add(offset)
    }

    /// Generates an integer in the closed interval `[min, max]`.
    pub fn next_range_i64(&mut self, min: i64, max: i64) -> i64 {
        if min >= max {
            return min;
        }
        let span = max.abs_diff(min);
        let Some(width) = span.checked_add(1) else {
            return self.next_u64() as i64;
        };
        let offset = self.next_u64().checked_rem(width).unwrap_or(0);
        min.wrapping_add_unsigned(offset)
    }

    /// Fills buffer with pseudorandom bytes.
    pub fn fill_bytes(&mut self, dest: &mut [u8]) {
        let (chunks, remainder) = dest.as_chunks_mut::<8>();
        for chunk in chunks {
            let val = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&val);
        }
        if !remainder.is_empty() {
            let val = self.next_u64().to_le_bytes();
            for (dest_byte, src_byte) in remainder.iter_mut().zip(val.iter()) {
                *dest_byte = *src_byte;
            }
        }
    }

    /// Returns a boolean with `p` chance of being true (0.0 to 1.0).
    pub fn gen_bool(&mut self, p: f64) -> bool {
        if p <= 0.0 {
            false
        } else if p >= 1.0 {
            true
        } else {
            let threshold = (p * f64::from(u32::MAX)) as u32;
            self.next_u32() < threshold
        }
    }

    /// Selects an element randomly from a non-empty slice.
    pub fn choose<'a, T>(&mut self, slice: &'a [T]) -> Option<&'a T> {
        let len = u64::try_from(slice.len()).ok()?;
        let idx = self.next_u64().checked_rem(len).and_then(|v| usize::try_from(v).ok())?;
        slice.get(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::FastPrng;

    #[test]
    fn test_range_bounds_and_empty_choose_no_panic() {
        let mut prng = FastPrng::new(42);
        for _ in 0..64 {
            let full_i = prng.next_range_i64(i64::MIN, i64::MAX);
            let wide_i = prng.next_range_i64(-10, i64::MAX);
            assert!(wide_i >= -10, "value {wide_i} fell below min -10");
            let full_u = prng.next_range_u64(0, u64::MAX);
            let _ = (full_i, full_u);
        }
        assert_eq!(prng.next_range_i64(5, 5), 5);
        assert_eq!(prng.next_range_i64(9, 5), 9);
        assert_eq!(prng.next_range_u64(7, 7), 7);
        assert_eq!(prng.next_range_u64(10, 7), 10);
        let empty: [u8; 0] = [];
        assert_eq!(prng.choose(&empty), None);
    }
}
