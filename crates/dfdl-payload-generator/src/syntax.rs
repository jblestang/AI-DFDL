//! Syntactic anomaly injector for DFDL payloads.
//!
//! Injects physical layer, framing, length, and bitstream defects into
//! serialized wire payloads to verify parser error detection and recovery:
//! - Truncation (premature EOF)
//! - Trailing garbage / framing overflow
//! - Header / prefix length mismatches
//! - Framing delimiter corruption (initiator, terminator, separator)
//! - Bitstream misalignment (unaligned bit shifts)
//! - Encoding character code unit violations
//! - Unmatched choice dispatch keys (handled pre-unparse via `SemanticAnomalyInjector`)
//!
//! # Architecture & Key Invariants
//!
//! All variants except `WrongDispatchKey` operate directly on a valid payload's
//! byte buffer `&[u8]` and return a newly allocated `Vec<u8>`:
//! - `DeclaredLengthMismatch` assumes big-endian unsigned integer length fields
//!   of width `1`, `2`, or `4` bytes and clamps distorted values rather than
//!   wrapping on underflow/overflow.
//! - `BitMisaligned` shifts bits right in MSB-first bit order, appending one
//!   trailing carry octet (`payload.len() + 1` bytes total).
//! - Out-of-bounds byte offsets for `DeclaredLengthMismatch`,
//!   `CorruptedFraming`, and `EncodingViolation` are safely ignored as no-ops.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Length Properties)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Kinds: `explicit`, `prefixed`, `delimited`)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types: Bit Order, Byte Order, Encoding)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups and Framing)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices and `dfdl:choiceDispatchKey`)

use crate::prng::FastPrng;
use dfdl_core::infoset::value::DfdlValue;

/// Specific category of syntactic mutation to apply to a DFDL payload.
///
/// Most variants corrupt serialized wire bytes via `SyntaxAnomalyInjector::apply`;
/// `WrongDispatchKey` is instead applied to the Infoset before unparsing by
/// `PayloadGenerator::generate_syntax_anomaly`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Length Properties)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Representation, Bit Order, Byte Order, Encoding)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Framing and Delimiters)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
#[derive(Debug, Clone, PartialEq)]
pub enum SyntaxAnomaly {
    /// Payload truncated by `cut_bytes` octets (causing premature EOF).
    ///
    /// The effective cut is bounded to `1..=payload.len().saturating_sub(1)`
    /// via `.min(len.saturating_sub(1)).max(1)`, leaving at least 1 octet when
    /// the input has 2 or more bytes and truncating to 0 on 1-byte or empty inputs.
    Truncated {
        /// Requested number of trailing octets to discard (1-byte minimum when non-empty).
        cut_bytes: usize,
    },
    /// Unexpected trailing bytes appended beyond schema boundaries.
    ///
    /// Tests whether the parser detects leftover unconsumed data or framing
    /// overflow after completing the root element.
    TrailingGarbage {
        /// Number of PRNG-generated octets to append, clamped to `[1, 1024]`.
        garbage_bytes: usize,
    },
    /// Declared length header or prefix modified to disagree with actual payload length.
    ///
    /// Decodes the target slice as a big-endian unsigned integer (`u8`, `u16`, or
    /// `u32`), applies `delta` with saturating/clamped arithmetic (never wrapping),
    /// and writes the distorted big-endian bytes back in-place.
    DeclaredLengthMismatch {
        /// 0-based byte offset in the payload where the length field begins.
        field_offset: usize,
        /// Field width in bytes (`1`, `2`, or `4`; other widths are no-ops).
        field_width: usize,
        /// Signed additive distortion delta applied with clamping to `[0, MAX]`.
        delta: i32,
    },
    /// Framing initiator or terminator sequence corrupted in the stream.
    ///
    /// Performs a bitwise NOT (`^= 0xFF`) on the single byte at `offset` if
    /// `offset < payload.len()`.
    CorruptedFraming {
        /// 0-based byte offset of the framing octet to invert.
        offset: usize,
    },
    /// Injects fractional bit shift (`1..=7` bits) desynchronizing bit-level fields.
    ///
    /// Shifts the entire payload right in MSB-first bit order, propagating
    /// shifted-out low bits into the high bits of the subsequent byte and
    /// appending one trailing carry byte.
    BitMisaligned {
        /// Requested right-shift in bits; reduced modulo 8 and floored to `1` if `0`.
        extra_bits: u8,
    },
    /// Injects invalid bytes violating the target character encoding.
    ///
    /// Overwrites the octet at `offset` with `0xFF` (illegal in UTF-8 and
    /// non-ASCII in 7-bit ASCII) if `offset < payload.len()`.
    EncodingViolation {
        /// 0-based byte offset where the illegal `0xFF` octet is written.
        offset: usize,
    },
    /// Injects a choice dispatch key that does not match any valid branch in the schema.
    ///
    /// This causes syntactic branch resolution failure during parsing. Because
    /// the key may live inside variable-length framing, the generator injects it
    /// into the Infoset prior to unparsing rather than mutating raw wire bytes.
    WrongDispatchKey {
        /// Discriminator element local name (without namespace prefix).
        discriminator_name: String,
        /// Invalid `DfdlValue` key injected into the discriminator element.
        invalid_key: DfdlValue,
    },
}

/// Stateless mutator that applies physical-layer syntactic anomalies to binary payloads.
pub struct SyntaxAnomalyInjector;

impl SyntaxAnomalyInjector {
    /// Applies a specific syntactic anomaly to a valid payload byte buffer.
    ///
    /// Clones `payload` into a new `Vec<u8>` and applies the requested byte- or
    /// bit-level corruption. `WrongDispatchKey` leaves the buffer unchanged
    /// because it must be injected at the Infoset/unparse stage.
    ///
    /// # Arguments
    ///
    /// * `payload` - Conforming wire bytes produced by valid payload generation.
    /// * `anomaly` - Syntactic defect descriptor to inject.
    /// * `prng` - Deterministic PRNG used to synthesize `TrailingGarbage` octets.
    ///
    /// # Returns
    ///
    /// A newly allocated `Vec<u8>` containing the corrupted payload (which may
    /// be shorter than `payload` for `Truncated` or longer for `TrailingGarbage`
    /// and `BitMisaligned`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Length Properties and Explicit/Prefixed Lengths)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Bit Order, Byte Order, and Character Encoding)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Framing Delimiters)
    pub fn apply(payload: &[u8], anomaly: &SyntaxAnomaly, prng: &mut FastPrng) -> Vec<u8> {
        // Clone the valid payload so mutations never alias or modify the caller's slice.
        let mut corrupted = payload.to_vec();

        match anomaly {
            SyntaxAnomaly::Truncated { cut_bytes } => {
                // Clamp cut to at least 1 byte and at most len - 1 (when len >= 2);
                // saturating_sub ensures empty or 1-byte buffers truncate safely to 0.
                let cut = (*cut_bytes).min(corrupted.len().saturating_sub(1)).max(1);
                corrupted.truncate(corrupted.len().saturating_sub(cut));
            }
            SyntaxAnomaly::TrailingGarbage { garbage_bytes } => {
                // Cap garbage length to [1, 1024] octets to avoid unbounded allocations.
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
                // Guard against offset + width overflow and out-of-bounds slices.
                if corrupted.len() >= field_offset.saturating_add(*field_width) {
                    match field_width {
                        1 => {
                            // Widen u8 to i32 before adding delta, then clamp to [0, 255] without wrapping.
                            if let Some(b) = corrupted.get_mut(*field_offset) {
                                *b = i32::from(*b).saturating_add(*delta).clamp(0, 255) as u8;
                            }
                        }
                        2 => {
                            // Decode big-endian u16, add signed delta in i32, and clamp >= 0
                            // before narrowing back to u16 (values above u16::MAX truncate on cast).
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
                            // Decode big-endian u32, widen to i64 for signed delta, clamp >= 0, and re-encode.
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
                        // Ignore unsupported field widths (e.g., 0, 3, or 8 bytes) as safe no-ops.
                        _ => {}
                    }
                }
            }
            SyntaxAnomaly::CorruptedFraming { offset } => {
                // Flip all 8 bits of the framing byte if the offset is within bounds.
                if let Some(b) = corrupted.get_mut(*offset) {
                    *b ^= 0xFF; // Invert framing byte
                }
            }
            SyntaxAnomaly::BitMisaligned { extra_bits } => {
                // Normalize shift into 1..=7 bits so a multiple of 8 still misaligns by 1 bit.
                let shift = extra_bits.checked_rem(8).unwrap_or(1).max(1);
                // Number of bits to shift the previous byte's remainder left into the next byte.
                let inv_shift = 8u8.saturating_sub(shift);
                // Bitmask extracting the `shift` least-significant bits carried into the next byte.
                let mask = 1u8
                    .checked_shl(u32::from(shift))
                    .unwrap_or(0)
                    .wrapping_sub(1);
                // Output grows by 1 byte to retain the final trailing carry bits.
                let mut shifted = Vec::with_capacity(corrupted.len().saturating_add(1));
                let mut carry = 0u8;
                for &b in &corrupted {
                    // Combine previous carry in the upper bits with the current byte shifted right.
                    let new_byte = carry.wrapping_shl(u32::from(inv_shift)) | (b >> shift);
                    shifted.push(new_byte);
                    carry = b & mask;
                }
                // Flush the remaining low bits from the final input byte into an extra trailing octet.
                shifted.push(carry.wrapping_shl(u32::from(inv_shift)));
                corrupted = shifted;
            }
            SyntaxAnomaly::EncodingViolation { offset } => {
                // Inject 0xFF (invalid UTF-8 start/continuation byte and non-ASCII) when in bounds.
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

/// Unit tests for `SyntaxAnomalyInjector` byte-level mutation and clamping behavior.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that 1-byte `DeclaredLengthMismatch` deltas clamp to `[0, 255]`
    /// rather than wrapping on underflow or overflow.
    #[test]
    fn test_declared_length_mismatch_1byte_clamps_non_wrapping() {
        // Arrange: deterministic PRNG (unused by DeclaredLengthMismatch).
        let mut prng = FastPrng::new(1);
        // Act: subtract 50 from 10 to exercise lower-bound clamping.
        let out_neg = SyntaxAnomalyInjector::apply(
            &[10],
            &SyntaxAnomaly::DeclaredLengthMismatch {
                field_offset: 0,
                field_width: 1,
                delta: -50,
            },
            &mut prng,
        );
        // Assert: clamped to 0 instead of wrapping modulo 256.
        assert_eq!(out_neg, vec![0]);

        // Act: add 100_000 to 240 to exercise upper-bound clamping.
        let out_pos = SyntaxAnomalyInjector::apply(
            &[240],
            &SyntaxAnomaly::DeclaredLengthMismatch {
                field_offset: 0,
                field_width: 1,
                delta: 100_000,
            },
            &mut prng,
        );
        // Assert: clamped to 255 instead of wrapping modulo 256.
        assert_eq!(out_pos, vec![255]);
    }
}
