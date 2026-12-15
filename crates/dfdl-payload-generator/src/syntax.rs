//! Syntactic anomaly injector for DFDL payloads.
//!
//! Injects physical layer, framing, length, and bitstream defects:
//! - Truncation (premature EOF)
//! - Trailing garbage / framing overflow
//! - Header / prefix length mismatches
//! - Framing delimiter corruption (initiator, terminator, separator)
//! - Bitstream misalignment (unaligned bit shifts)
//! - Encoding character code unit violations
//!
//! Standard reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

use crate::prng::FastPrng;
use dfdl_core::infoset::value::DfdlValue;

/// Specific category of syntactic mutation to apply to a payload.
#[derive(Debug, Clone, PartialEq)]
pub enum SyntaxAnomaly {
    /// Payload truncated by `cut_bytes` octets (causing premature EOF).
    Truncated {
        /// Number of trailing octets to discard.
        cut_bytes: usize,
    },
    /// Unexpected trailing bytes appended beyond schema boundaries.
    TrailingGarbage {
        /// Number of arbitrary octets to append.
        garbage_bytes: usize,
    },
    /// Declared length header or prefix modified to disagree with actual payload length.
    DeclaredLengthMismatch {
        /// Byte offset in payload where length field is located.
        field_offset: usize,
        /// Field width in bytes (e.g. 2 for u16).
        field_width: usize,
        /// Additive distortion delta (+/-).
        delta: i32,
    },
    /// Framing initiator or terminator sequence corrupted in the stream.
    CorruptedFraming {
        /// Byte offset of the framing sequence to corrupt.
        offset: usize,
    },
    /// Injects fractional bit shift (1 to 7 bits) desynchronizing bit-level fields.
    BitMisaligned {
        /// Number of extra bits to shift (1..=7).
        extra_bits: u8,
    },
    /// Injects invalid bytes violating the target character encoding.
    EncodingViolation {
        /// Offset where invalid bytes should be injected.
        offset: usize,
    },
    /// Injects a choice dispatch key that does not match any valid branch in the schema.
    /// This causes syntactic branch resolution failure during parsing.
    WrongDispatchKey {
        /// Discriminator element local name.
        discriminator_name: String,
        /// Invalid key value.
        invalid_key: DfdlValue,
    },
}

/// Applies syntactic mutations to binary payloads.
pub struct SyntaxAnomalyInjector;

impl SyntaxAnomalyInjector {
    /// Applies a specific syntactic anomaly to a valid payload byte buffer.
    pub fn apply(payload: &[u8], anomaly: &SyntaxAnomaly, prng: &mut FastPrng) -> Vec<u8> {
        let mut corrupted = payload.to_vec();

        match anomaly {
            SyntaxAnomaly::Truncated { cut_bytes } => {
                let cut = (*cut_bytes).min(corrupted.len().saturating_sub(1)).max(1);
                corrupted.truncate(corrupted.len().saturating_sub(cut));
            }
            SyntaxAnomaly::TrailingGarbage { garbage_bytes } => {
                let count = (*garbage_bytes).clamp(1, 1024);
                let mut garbage = vec![0u8; count];
                prng.fill_bytes(&mut garbage);
                corrupted.extend_from_slice(&garbage);
            }
            SyntaxAnomaly::DeclaredLengthMismatch {
                field_offset,
                field_width,
                delta,
            } => {
                if corrupted.len() >= field_offset.saturating_add(*field_width) {
                    match field_width {
                        1 => {
                            if let Some(b) = corrupted.get_mut(*field_offset) {
                                *b = i32::from(*b).saturating_add(*delta).clamp(0, 255) as u8;
                            }
                        }
                        2 => {
                            if let Some(slice) =
                                corrupted.get_mut(*field_offset..field_offset.saturating_add(2))
                            {
                                if let Ok(raw) = <[u8; 2]>::try_from(&*slice) {
                                    let orig = u16::from_be_bytes(raw);
                                    let distorted =
                                        i32::from(orig).saturating_add(*delta).max(0) as u16;
                                    slice.copy_from_slice(&distorted.to_be_bytes());
                                }
                            }
                        }
                        4 => {
                            if let Some(slice) =
                                corrupted.get_mut(*field_offset..field_offset.saturating_add(4))
                            {
                                if let Ok(raw) = <[u8; 4]>::try_from(&*slice) {
                                    let orig = u32::from_be_bytes(raw);
                                    let distorted =
                                        i64::from(orig).saturating_add(i64::from(*delta)).max(0)
                                            as u32;
                                    slice.copy_from_slice(&distorted.to_be_bytes());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxAnomaly::CorruptedFraming { offset } => {
                if let Some(b) = corrupted.get_mut(*offset) {
                    *b ^= 0xFF; // Invert framing byte
                }
            }
            SyntaxAnomaly::BitMisaligned { extra_bits } => {
                let shift = extra_bits.checked_rem(8).unwrap_or(1).max(1);
                let inv_shift = 8u8.saturating_sub(shift);
                let mask = 1u8.checked_shl(u32::from(shift)).unwrap_or(0).wrapping_sub(1);
                let mut shifted = Vec::with_capacity(corrupted.len().saturating_add(1));
                let mut carry = 0u8;
                for &b in &corrupted {
                    let new_byte = carry.wrapping_shl(u32::from(inv_shift)) | (b >> shift);
                    shifted.push(new_byte);
                    carry = b & mask;
                }
                shifted.push(carry.wrapping_shl(u32::from(inv_shift)));
                corrupted = shifted;
            }
            SyntaxAnomaly::EncodingViolation { offset } => {
                if let Some(b) = corrupted.get_mut(*offset) {
                    *b = 0xFF; // Non-ASCII / illegal code point
                }
            }
            SyntaxAnomaly::WrongDispatchKey { .. } => {
                // WrongDispatchKey is injected at the infoset / unparsing level.
            }
        }

        corrupted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_declared_length_mismatch_1byte_clamps_non_wrapping() {
        let mut prng = FastPrng::new(1);
        let out_neg = SyntaxAnomalyInjector::apply(
            &[10],
            &SyntaxAnomaly::DeclaredLengthMismatch {
                field_offset: 0,
                field_width: 1,
                delta: -50,
            },
            &mut prng,
        );
        assert_eq!(out_neg, vec![0]);

        let out_pos = SyntaxAnomalyInjector::apply(
            &[240],
            &SyntaxAnomaly::DeclaredLengthMismatch {
                field_offset: 0,
                field_width: 1,
                delta: 100_000,
            },
            &mut prng,
        );
        assert_eq!(out_pos, vec![255]);
    }
}
