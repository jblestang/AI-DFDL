//! Nibble-packed (Packed Decimal, BCD, IBM 4690) framing helper for unparsing.
//!
//! Lives under `crate::framing` so prefix-length payload emission and binary
//! scalar unparsers share one helper without creating an `element <-> framing` cycle.

extern crate alloc;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Padding and diagnostic specification passed to `UnparserEngine::write_nibble_packed_bytes`.
pub(crate) struct NibblePackedSpec<'a> {
    /// Explicit bit width when bounded, or `None` for minimal byte output.
    pub(crate) requested_bits_opt: Option<usize>,
    /// Minimum bit width allowed for the representation (`4` or `8`).
    pub(crate) min_bits: usize,
    /// Full-byte leading pad value (`0x00` for packed/BCD, `0xFF` for IBM 4690).
    pub(crate) pad_byte: u8,
    /// High-nibble pad value for odd-nibble widths (`0x00` or `0x0F`).
    pub(crate) high_pad_nibble: u8,
    /// Human-readable representation label for error messages.
    pub(crate) rep_label: &'a str,
    /// Diagnostic error kind emitted for invalid explicit bit widths.
    pub(crate) len_err_kind: DFDLErrorKind,
}

impl<'a> UnparserEngine<'a> {
    /// Writes packed/BCD bytes with exact 4-bit nibble or 8-bit byte framing and overflow validation.
    ///
    /// Supports both unbounded writes (`requested_bits_opt == None`, writing `bytes` verbatim)
    /// and explicit bit-width writes (enforcing `bits >= min_bits` and `bits % 4 == 0`).
    /// For byte-aligned explicit widths (`bits % 8 == 0`), prepends `pad_byte` octets; for
    /// odd-nibble widths (`bits % 8 == 4`), strips any synthetic leading `high_pad_nibble`
    /// produced by byte-aligned encoders (`encode_packed_decimal_with_signs`,
    /// `encode_ibm4690_packed_digits`, `encode_bcd_digits`), verifies active nibble count fits
    /// `bits / 4`, writes leading `high_pad_nibble` padding, and emits the active nibbles.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Byte-aligned encoded packed/BCD/IBM4690 byte slice.
    /// - `requested_bits_opt`: Explicit or prefixed length in bits, or `None` for unpadded write.
    /// - `min_bits`: Minimum valid bit width (`8` for IBM packed decimal, `4` for BCD/IBM4690).
    /// - `pad_byte`: Full-byte pad value (`0x00` for Packed/BCD, `0xFF` for IBM 4690).
    /// - `high_pad_nibble`: Leading 4-bit filler nibble (`0x00` for Packed/BCD, `0x0F` for IBM 4690).
    /// - `rep_label`: Human-readable representation name used in diagnostics.
    /// - `len_err_kind`: Error kind (`SchemaDefinition` or `Unparse`) for invalid `bits` constraints.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all padded nibbles/bytes are written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `len_err_kind` if `bits < min_bits` or `bits` is not a multiple of 4, or
    /// `DFDLErrorKind::Unparse` if the encoded byte or nibble length exceeds `bits`.
    ///
    /// # Odd-Nibble Padding & Synthetic Nibble Stripping
    ///
    /// Byte-oriented encoders (`encode_packed_decimal_with_signs`, `encode_ibm4690_packed_digits`,
    /// `encode_bcd_digits`) always return full bytes by prepending `high_pad_nibble` (`0x00` or
    /// `0x0F`) when the natural nibble count is odd. When `requested_bits_opt` specifies an odd
    /// nibble width (`8k + 4` bits), this helper detects that synthetic leading nibble via
    /// `has_synth_pad`, subtracts it from `active_nibbles`, left-pads to `target_nibbles`, and
    /// writes the remaining nibbles without an extra pad nibble.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 nibble framing)
    pub(crate) fn write_nibble_packed_bytes(
        &mut self,
        bytes: &[u8],
        spec: &NibblePackedSpec<'_>,
    ) -> DFDLResult<()> {
        let NibblePackedSpec {
            requested_bits_opt,
            min_bits,
            pad_byte,
            high_pad_nibble,
            rep_label,
            len_err_kind,
        } = *spec;
        // Without an explicit bit length, emit the minimal encoded bytes directly.
        let Some(bits) = requested_bits_opt else {
            return self.writer.write_bytes(bytes);
        };
        // Packed/BCD formats require nibble-multiple bit lengths >= representation minimum.
        if bits < min_bits || !bits.is_multiple_of(4) {
            let err_prefix = if len_err_kind == DFDLErrorKind::Unparse {
                "Unparse Error"
            } else {
                "Schema Definition Error"
            };
            return Err(DFDLError::from_class(
                dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange)
                    .project_to_kind(len_err_kind),
                &alloc::format!(
                    "{}: Length {} bits invalid for {} (minimum {} bits, multiple of 4)",
                    err_prefix,
                    bits,
                    rep_label,
                    min_bits
                ),
            ));
        }
        let rem8 = bits.checked_rem(8).unwrap_or(0);
        // Byte-aligned width (8k bits): check byte overflow and left-pad with `pad_byte`.
        if rem8 == 0 {
            let target_bytes = bits.checked_div(8).unwrap_or(0);
            // Reject encoded representations wider than the explicit byte width.
            if bytes.len() > target_bytes {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: {} byte length ({}) exceeds explicit length ({} bytes)",
                        rep_label,
                        bytes.len(),
                        target_bytes
                    ),
                ));
            }
            // Left-pad leading bytes (`0x00` for Packed/BCD, `0xFF` for IBM 4690).
            let pad = target_bytes.saturating_sub(bytes.len());
            for _ in 0..pad {
                self.writer.write_bits(u64::from(pad_byte), 8)?;
            }
            // Emit encoded payload octets.
            for &b in bytes {
                self.writer.write_bits(u64::from(b), 8)?;
            }
            return Ok(());
        }

        // Odd nibble width (8k + 4 bits): compute exact active nibble slice skipping any synthetic high pad nibble.
        let target_nibbles = bits.checked_div(4).unwrap_or(0);
        let first_hi = bytes.first().copied().unwrap_or(0) >> 4;
        // Detect if byte[0]'s high nibble is a byte-alignment pad added by the encoder.
        let has_synth_pad = !bytes.is_empty() && first_hi == (high_pad_nibble & 0x0F);
        let active_nibbles = bytes
            .len()
            .saturating_mul(2)
            .saturating_sub(usize::from(has_synth_pad));
        // Reject if active digits (+ optional sign nibble) exceed `target_nibbles`.
        if active_nibbles > target_nibbles {
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::ValueOutOfRange,
                &alloc::format!(
                    "Unparse Error: {} nibble length ({}) exceeds explicit length ({} bits)",
                    rep_label,
                    active_nibbles,
                    bits
                ),
            ));
        }
        // Emit missing leading pad nibbles before writing the active nibbles.
        let pad_nibbles = target_nibbles.saturating_sub(active_nibbles);
        for _ in 0..pad_nibbles {
            self.writer
                .write_bits(u64::from(high_pad_nibble & 0x0F), 4)?;
        }
        if has_synth_pad {
            // Drop the encoder's synthetic leading pad nibble and write the low nibble of byte[0] as 4 bits.
            if let Some((&first, rest)) = bytes.split_first() {
                self.writer.write_bits(u64::from(first & 0x0F), 4)?;
                for &b in rest {
                    self.writer.write_bits(u64::from(b), 8)?;
                }
            }
        } else {
            // No synthetic pad nibble present; emit all encoded bytes directly.
            for &b in bytes {
                self.writer.write_bits(u64::from(b), 8)?;
            }
        }
        Ok(())
    }
}
