//! Text, binary, packed, and BCD payload emission for `dfdl:lengthKind="prefixed"`.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::{write_fill_padding, NibblePackedSpec};
use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::SemanticTerm;

impl<'a> UnparserEngine<'a> {
    /// Formats, pads/justifies, and writes a text-represented `prefixLengthType` payload.
    ///
    /// Handles both character-unit / sub-byte prefixes (padding with `pad_char` or trailing
    /// `fillByte` bits under `textPadKind="none"`) and byte-unit prefixes (justifying `pad_bytes`
    /// slots and trailing `fillByte` bits up to `prefix_bits`).
    ///
    /// # Arguments
    /// - `raw_val`: Non-negative length value to format as text.
    /// - `desc`: Text `PrefixLengthDescriptor` supplying padding, justification, and base/pattern.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix field.
    /// - `prefix_bits`: Target fixed width of the prefix field in bits.
    ///
    /// # Returns
    /// `Ok(())` once the text prefix and any padding/fill bits are written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if the formatted value exceeds `target_chars` or
    /// `target_bytes`, or if `encodingErrorPolicy="error"` rejects an unmappable digit or pad char.
    ///
    /// # Implementation Notes & Edge Cases
    /// - When `desc.length_units == Characters` or `eff_enc` is sub-byte, padding is computed in
    ///   character counts (`target_chars`) and `TextJustification::Center` places `ceil(pad_len / 2)`
    ///   characters on the left.
    /// - When `desc.length_units == Bytes` on a byte-aligned encoding, padding inserts whole encoded
    ///   `pad_char` byte sequences (`pad_slots = rem / pad_bytes.len()`); any sub-character remainder
    ///   plus `textPadKind="none"` shortfall is filled with `fillByte`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text padding and justification
    pub(super) fn emit_prefix_text_payload(
        &mut self,
        raw_val: u64,
        desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_enc: &dfdl_core::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<()> {
        let s = Self::format_prefix_text(raw_val, desc, self.schema, term);
        // Resolve padding policy, default space pad char, and right-aligned text-number justification.
        let is_pad_none = desc.text_pad_kind == Some(dfdl_sir::types::TextPadKind::None);
        let pad_c = desc.pad_char.unwrap_or(' ');
        let just = desc
            .text_number_justification
            .unwrap_or(dfdl_sir::types::TextJustification::Right);
        let is_sub_byte = eff_enc.char_bits().is_some();
        // Character-unit or sub-byte prefix path.
        if desc.length_units == dfdl_sir::types::LengthUnits::Characters || is_sub_byte {
            // Character bit width `cb` determines how many characters fit into `prefix_bits`.
            let cb = eff_enc
                .char_bits()
                .unwrap_or_else(|| dfdl_core::encoding::encoding_char_width_bits(eff_enc))
                .max(1);
            let target_chars = prefix_bits
                .checked_div(cb)
                .unwrap_or_else(|| prefix_bits.div_ceil(8));
            let s_chars = s.chars().count();
            // Reject formatted prefix numbers wider than the declared character width.
            if s_chars > target_chars {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Prefixed length value {} ({} chars) exceeds prefixLengthType '{}' width ({} chars)",
                        raw_val, s_chars, desc.name, target_chars
                    ),
                ));
            }
            if is_pad_none {
                // Without `padChar` padding, write raw digits and fill remaining bits with `fillByte`.
                self.write_prefix_text_segment(
                    &s,
                    eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                let written_bits = if is_sub_byte {
                    s_chars.saturating_mul(cb)
                } else {
                    dfdl_core::encoding::encode_text_string(&s, eff_enc)
                        .len()
                        .saturating_mul(8)
                };
                // Emit trailing `fillByte` bits when the unpadded digits occupy fewer than `prefix_bits`.
                if prefix_bits > written_bits {
                    let fill = desc
                        .fill_byte
                        .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                    write_fill_padding(
                        self.writer,
                        fill,
                        prefix_bits.saturating_sub(written_bits),
                    )?;
                }
            } else {
                // Apply Left / Center / Right justification with `pad_c` up to `target_chars`.
                let out = if s_chars < target_chars {
                    let pad_len = target_chars.saturating_sub(s_chars);
                    let (left_pad, right_pad) = match just {
                        dfdl_sir::types::TextJustification::Left => (0, pad_len),
                        dfdl_sir::types::TextJustification::Center => {
                            // Center justification biases odd remainder toward left padding via `div_ceil(2)`.
                            let l = pad_len.div_ceil(2);
                            (l, pad_len.saturating_sub(l))
                        }
                        dfdl_sir::types::TextJustification::Right
                        | dfdl_sir::types::TextJustification::None => (pad_len, 0),
                    };
                    let mut padded = String::with_capacity(s.len().saturating_add(pad_len));
                    // Emit leading padding characters (Right/Center/None justification).
                    for _ in 0..left_pad {
                        padded.push(pad_c);
                    }
                    padded.push_str(&s);
                    // Emit trailing padding characters (Left/Center justification).
                    for _ in 0..right_pad {
                        padded.push(pad_c);
                    }
                    padded
                } else {
                    // Formatted value already fills `target_chars` exactly.
                    s
                };
                let out_chars = out.chars().count();
                self.write_prefix_text_segment(
                    &out,
                    eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                // Sub-byte `lengthUnits="bytes"` prefixes may need trailing fill bits after the last char.
                if is_sub_byte {
                    let written_bits = out_chars.saturating_mul(cb);
                    if prefix_bits > written_bits {
                        let fill = desc
                            .fill_byte
                            .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                        write_fill_padding(
                            self.writer,
                            fill,
                            prefix_bits.saturating_sub(written_bits),
                        )?;
                    }
                }
            }
            return Ok(());
        }

        // Byte-unit byte-aligned text prefix path.
        let target_bytes = prefix_bits / 8;
        // Validate digit characters against `eff_enc` before encoding if `encodingErrorPolicy="error"`.
        if term.framing.encoding_error_policy_error {
            if let Some(ch) = dfdl_core::encoding::find_unmappable_char(&s, eff_enc) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_enc
                    ),
                ));
            }
        }
        let mut encoded_s = dfdl_core::encoding::encode_text_string(&s, eff_enc);
        // Reject encoded prefix numbers wider than `target_bytes`.
        if encoded_s.len() > target_bytes {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Prefixed length value {} ({} bytes) exceeds prefixLengthType '{}' width ({} bytes)",
                    raw_val,
                    encoded_s.len(),
                    desc.name,
                    target_bytes
                ),
            ));
        }
        // Pad with whole encoded `pad_c` slots when padding is enabled and space remains.
        if !is_pad_none && encoded_s.len() < target_bytes {
            let mut pad_str = String::new();
            pad_str.push(pad_c);
            // Validate `pad_char` representability as well when `encodingErrorPolicy="error"`.
            if term.framing.encoding_error_policy_error {
                if let Some(ch) = dfdl_core::encoding::find_unmappable_char(&pad_str, eff_enc) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                            ch,
                            ch as u32,
                            eff_enc
                        ),
                    ));
                }
            }
            let pad_bytes = dfdl_core::encoding::encode_text_string(&pad_str, eff_enc);
            if !pad_bytes.is_empty() {
                let rem = target_bytes.saturating_sub(encoded_s.len());
                // Only insert whole encoded `pad_char` units; sub-char leftover bytes use `fillByte`.
                let pad_slots = rem.checked_div(pad_bytes.len()).unwrap_or(0);
                let (left_slots, right_slots) = match just {
                    dfdl_sir::types::TextJustification::Left => (0, pad_slots),
                    dfdl_sir::types::TextJustification::Center => {
                        // Bias odd pad slot count toward left padding for Center justification.
                        let l = pad_slots.div_ceil(2);
                        (l, pad_slots.saturating_sub(l))
                    }
                    dfdl_sir::types::TextJustification::Right
                    | dfdl_sir::types::TextJustification::None => (pad_slots, 0),
                };
                let mut full = Vec::with_capacity(target_bytes);
                // Assemble `[left_pad_bytes][encoded_digits][right_pad_bytes]`.
                for _ in 0..left_slots {
                    full.extend_from_slice(&pad_bytes);
                }
                full.extend_from_slice(&encoded_s);
                for _ in 0..right_slots {
                    full.extend_from_slice(&pad_bytes);
                }
                encoded_s = full;
            }
        }
        self.writer.write_bytes(&encoded_s)?;
        // Emit trailing `fillByte` bits under `textPadKind="none"` or partial multi-byte pad remainder.
        // `desc.fill_byte` takes precedence over the parent element's `dfdl:fillByte` when defined.
        let written_bits = encoded_s.len().saturating_mul(8);
        if prefix_bits > written_bits {
            // Resolve the fill byte lazily only when `prefix_bits` actually exceeds `written_bits`.
            let fill = desc
                .fill_byte
                .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
            write_fill_padding(self.writer, fill, prefix_bits.saturating_sub(written_bits))?;
        }
        Ok(())
    }

    /// Encodes and writes a binary-represented `prefixLengthType` integer (`Packed`, `Bcd`,
    /// `Ibm4690Packed`, or `Binary`).
    ///
    /// For `BinaryNumberRep::Binary`, checks `raw_val` against the signed/unsigned maximum
    /// representable in `prefix_bits`, supports `<= 64`-bit prefixes via `order_prefix_bits_with_bo`
    /// + `write_bits`, and supports `65..=8192`-bit prefixes by zero-extending in `eff_bo`.
    ///
    /// # Arguments
    /// - `raw_val`: Non-negative integer length value to encode.
    /// - `desc`: Binary `PrefixLengthDescriptor` specifying representation, signedness, and sign codes.
    /// - `term`: `SemanticTerm` owning the prefixed element (consulted for `binary_packed_sign_codes`).
    /// - `eff_bo`: Effective `ByteOrder` for binary integer emission.
    /// - `prefix_bits`: Target bit width of the prefix field.
    ///
    /// # Returns
    /// `Ok(())` once the binary prefix bits/bytes are written.
    ///
    /// # Errors
    /// Returns `Unparse` if `raw_val` overflows `prefix_bits`, `SchemaDefinition` for invalid
    /// nibble-packed widths, or `ImplementationLimit` if `prefix_bits` exceeds 8192 bits.
    ///
    /// # Edge Cases & Limits
    /// - `Packed` enforces a minimum width of 8 bits (1 digit + 1 sign nibble) with `0x00` high padding.
    /// - `Bcd` enforces a minimum width of 4 bits with `0x00` high padding.
    /// - `Ibm4690Packed` enforces a minimum width of 4 bits and pads unused high bytes/nibbles with
    ///   `0xFF` / `0x0F`.
    /// - `Binary` rejects `prefix_bits > 8192` (`1024` bytes) with `DFDLErrorKind::ImplementationLimit`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Binary integer representation
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Packed / BCD / IBM4690 packed
    pub(super) fn emit_prefix_binary_payload(
        &mut self,
        raw_val: u64,
        desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_bo: dfdl_core::io::traits::ByteOrder,
        prefix_bits: usize,
    ) -> DFDLResult<()> {
        match desc.binary_number_rep {
            dfdl_sir::types::BinaryNumberRep::Packed => {
                // Packed decimal requires at least 8 bits (1 digit + 1 sign nibble) and `0x00` high padding.
                let digits = alloc::format!("{}", raw_val);
                // Inherit `binaryPackedSignCodes` from the prefix descriptor, or reuse the
                // parent term's pre-parsed SIR sign codes (defaulting to standard C/D/F/C).
                let bytes = if desc.binary_packed_sign_codes.is_some() {
                    dfdl_core::util::encode_packed_decimal_with_signs(
                        &digits,
                        false,
                        desc.binary_packed_sign_codes.as_deref(),
                        desc.is_signed,
                    )?
                } else {
                    let bf = self.schema.term_binary_format(term.id);
                    if bf.is_some_and(|b| b.parsed_packed_sign_codes.is_some())
                        || bf
                            .and_then(|b| b.binary_packed_sign_codes.as_deref())
                            .is_none()
                    {
                        dfdl_core::util::encode_packed_decimal_with_parsed_signs(
                            &digits,
                            false,
                            bf.and_then(|b| b.parsed_packed_sign_codes),
                            desc.is_signed,
                        )?
                    } else {
                        dfdl_core::util::encode_packed_decimal_with_signs(
                            &digits,
                            false,
                            bf.and_then(|b| b.binary_packed_sign_codes.as_deref()),
                            desc.is_signed,
                        )?
                    }
                };
                self.write_nibble_packed_bytes(
                    &bytes,
                    &NibblePackedSpec {
                        requested_bits_opt: Some(prefix_bits),
                        min_bits: 8,
                        pad_byte: 0x00,
                        high_pad_nibble: 0x00,
                        rep_label: "packed decimal",
                        len_err_kind: DFDLErrorKind::SchemaDefinition,
                    },
                )
            }
            dfdl_sir::types::BinaryNumberRep::Bcd => {
                // Unsigned BCD requires at least 4 bits (1 nibble) and zero-fills unused high nibbles.
                let bytes = dfdl_core::util::encode_bcd(raw_val, None)?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    &NibblePackedSpec {
                        requested_bits_opt: Some(prefix_bits),
                        min_bits: 4,
                        pad_byte: 0x00,
                        high_pad_nibble: 0x00,
                        rep_label: "BCD",
                        len_err_kind: DFDLErrorKind::SchemaDefinition,
                    },
                )
            }
            dfdl_sir::types::BinaryNumberRep::Ibm4690Packed => {
                // IBM 4690 packed decimal pads unused high bytes/nibbles with `0xFF` / `0x0F`.
                let digits = alloc::format!("{}", raw_val);
                let bytes = dfdl_core::util::encode_ibm4690_packed_digits(&digits, false);
                self.write_nibble_packed_bytes(
                    &bytes,
                    &NibblePackedSpec {
                        requested_bits_opt: Some(prefix_bits),
                        min_bits: 4,
                        pad_byte: 0xFF,
                        high_pad_nibble: 0x0F,
                        rep_label: "IBM 4690 packed decimal",
                        len_err_kind: DFDLErrorKind::SchemaDefinition,
                    },
                )
            }
            dfdl_sir::types::BinaryNumberRep::Binary => {
                // Compute signed or unsigned representable upper bound for `prefix_bits`.
                let max_val = if desc.is_signed {
                    if prefix_bits == 0 {
                        // Zero-bit signed prefix can only hold `0`.
                        0
                    } else if prefix_bits == 64 {
                        // 64-bit signed integer maximum (`2^63 - 1`).
                        i64::MAX as u64
                    } else if prefix_bits > 64 {
                        // `raw_val` is `u64`, so any signed integer wider than 64 bits fits all `u64` values.
                        u64::MAX
                    } else {
                        // Positive signed range in `N` bits is `2^(N-1) - 1`.
                        (1_u64 << prefix_bits.saturating_sub(1)).saturating_sub(1)
                    }
                } else if prefix_bits == 0 {
                    // Zero-bit unsigned prefix can only hold `0`.
                    0
                } else if prefix_bits >= 64 {
                    // 64-bit or wider unsigned prefix accepts every `u64` length.
                    u64::MAX
                } else {
                    // Unsigned range in `N` bits is `2^N - 1`.
                    (1_u64 << prefix_bits).saturating_sub(1)
                };
                // Reject lengths that cannot be represented in `prefix_bits`.
                if raw_val > max_val {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Prefix length value {} exceeds maximum for '{}' ({} bits)",
                            raw_val, desc.name, prefix_bits
                        ),
                    ));
                }
                if prefix_bits <= 64 {
                    // Standard <= 64-bit integer: reorder bytes if LE+MSBF and emit via `write_bits`.
                    let prefix_val_u64 =
                        self.order_prefix_bits_with_bo(raw_val, prefix_bits, eff_bo);
                    self.writer.write_bits(prefix_val_u64, prefix_bits)
                } else {
                    // Wide binary integer (> 64 bits): enforce 1024-byte (8192-bit) cap and zero-pad.
                    // `div_ceil(8)` ensures non-byte-multiple widths count the final partial byte toward the cap.
                    let total_bytes = prefix_bits.div_ceil(8);
                    if total_bytes > 1024 {
                        // Reject oversized bit widths to bound stack/loop work cleanly.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Binary prefix length bit width exceeds 8192-bit limit",
                        ));
                    }
                    // Split `prefix_bits` into whole bytes (`full_bytes`) and trailing partial bits (`rem8`).
                    let rem8 = prefix_bits % 8;
                    let full_bytes = prefix_bits / 8;
                    // Number of extra zero-extension full bytes beyond the 8 bytes of `raw_val`.
                    let zero_full_bytes = full_bytes.saturating_sub(8);
                    if eff_bo == dfdl_core::io::traits::ByteOrder::LittleEndian {
                        // Little-endian: low 8 value bytes first, then high zero bytes and partial bits.
                        for b in raw_val.to_le_bytes() {
                            self.writer.write_bits(u64::from(b), 8)?;
                        }
                        // Zero-extend the high-order full bytes.
                        for _ in 0..zero_full_bytes {
                            self.writer.write_bits(0, 8)?;
                        }
                        // Trailing partial bits sit at the most-significant end after full bytes.
                        if rem8 > 0 {
                            self.writer.write_bits(0, rem8)?;
                        }
                    } else {
                        // Big-endian: high partial bits and zero bytes first, then 8 big-endian value bytes.
                        if rem8 > 0 {
                            self.writer.write_bits(0, rem8)?;
                        }
                        // Zero-extend the high-order full bytes before the 64-bit value payload.
                        for _ in 0..zero_full_bytes {
                            self.writer.write_bits(0, 8)?;
                        }
                        for b in raw_val.to_be_bytes() {
                            self.writer.write_bits(u64::from(b), 8)?;
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    /// Reorders `raw_val` bytes for `prefix_bits <= 64` when `byte_order` is `LittleEndian` under
    /// MSBF bit order.
    ///
    /// Under `BitOrder::LeastSignificantBitFirst`, `BitWriter` naturally streams bits low-to-high
    /// across byte boundaries in little-endian order, so no byte swap is performed.
    ///
    /// # Implementation Notes
    /// Delegates to `dfdl_core::util::order_integer_bytes_unparse`, which handles both full-byte
    /// widths (`8k`) and non-byte-multiple bit widths (`8k + r`) without altering partial-byte tail
    /// bit placement.
    ///
    /// # Arguments
    /// - `raw_val`: Unparsed integer prefix value.
    /// - `prefix_bits`: Bit width (`<= 64`).
    /// - `byte_order`: Target `ByteOrder`.
    ///
    /// # Returns
    /// Reordered `u64` ready for `BitWriter::write_bits`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte order and bit order interaction
    fn order_prefix_bits_with_bo(
        &mut self,
        raw_val: u64,
        prefix_bits: usize,
        byte_order: ByteOrder,
    ) -> u64 {
        // Under MSBF, little-endian multi-byte integers require byte reversal before `write_bits`.
        if byte_order == ByteOrder::LittleEndian
            && self.writer.bit_order() != dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
        {
            dfdl_core::util::order_integer_bytes_unparse(
                raw_val,
                prefix_bits,
                ByteOrder::LittleEndian,
            )
        } else {
            // Big-endian or LSBF: `BitWriter::write_bits` consumes `raw_val` directly without swapping.
            raw_val
        }
    }
}
