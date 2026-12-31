//! Prefixed-length framing, fixed-point width resolution, and nested prefix emission.

mod loop_exec;
mod payload;

extern crate alloc;
use alloc::string::String;

use super::write_fill_padding;
use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm};

/// Encoding, units, and width context passed to `UnparserEngine::resolve_prefix_raw_value_and_bounds`.
struct PrefixBoundsCtx<'a> {
    include_prefix_len: bool,
    parent_units: dfdl_sir::types::LengthUnits,
    parent_enc: &'a dfdl_core::encoding::EncodingKind,
    eff_enc: &'a dfdl_core::encoding::EncodingKind,
    prefix_bits: usize,
}

/// Parent framing context passed to [`UnparserEngine::write_prefix_length_desc`].
struct PrefixParentCtx<'a> {
    include_prefix_len: bool,
    parent_units: dfdl_sir::types::LengthUnits,
    parent_enc: &'a dfdl_core::encoding::EncodingKind,
}

/// Target descriptor/encoding context passed to prefix wire-length measurement helpers.
struct PrefixFormatTarget<'a> {
    desc: &'a dfdl_sir::semantic::PrefixLengthDescriptor,
    schema: &'a SemanticSchema,
    term: &'a SemanticTerm,
    eff_enc: &'a dfdl_core::encoding::EncodingKind,
}

/// Target descriptor/width context passed to [`UnparserEngine::emit_nested_prefix_length`].
struct PrefixMeasureTarget<'a> {
    desc: &'a dfdl_sir::semantic::PrefixLengthDescriptor,
    term: &'a SemanticTerm,
    eff_enc: &'a dfdl_core::encoding::EncodingKind,
    prefix_bits: usize,
}

/// Bundled inputs passed to [`UnparserEngine::resolve_prefix_raw_value_and_wire_len`].
struct PrefixResolveTarget<'a> {
    val_len: usize,
    desc: &'a dfdl_sir::semantic::PrefixLengthDescriptor,
    term: &'a SemanticTerm,
    ctx: &'a PrefixBoundsCtx<'a>,
}

impl<'a> UnparserEngine<'a> {
    /// Writes the length prefix for a `dfdl:lengthKind="prefixed"` `SemanticTerm`.
    ///
    /// Uses `term`'s resolved `prefixLengthType` descriptor (falling back to builtin
    /// `"xs:unsignedShort"` when absent) and forwards `term`'s `prefixIncludesPrefixLength`,
    /// `lengthUnits`, and effective encoding to `write_prefix_length_desc`.
    ///
    /// # Arguments
    /// - `val_len`: Serialized payload length in `term.framing.length_units` (excluding the prefix).
    /// - `term`: `SemanticTerm` with `dfdl:lengthKind="prefixed"`.
    ///
    /// # Returns
    /// `Ok(())` once the prefix (and any nested prefixes) have been written.
    ///
    /// # Errors
    /// Propagates schema definition, facet-bound, encoding, alignment, or writer errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length
    pub(crate) fn write_prefix_length(
        &mut self,
        val_len: usize,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Fetch `ExtendedFramingProps` carrying `prefixLengthType` and `prefixIncludesPrefixLength`.
        let ext_framing = self.core.schema.term_extended_framing(term.id);
        let desc = ext_framing
            .and_then(|e| e.prefix_length_type.as_deref())
            .ok_or_else(|| {
                DFDLError::sde_static(
                    dfdl_core::SdeKind::MissingRequiredProperty,
                    "Schema Definition Error: lengthKind='prefixed' requires a resolved dfdl:prefixLengthType",
                )
            })?;
        // Snapshot the parent element's effective encoding and self-inclusion flag for unit conversion.
        let parent_enc = *self.eff_encoding_ref(term);
        let include_prefix_len = ext_framing.is_some_and(|e| e.prefix_includes_prefix_length);
        self.write_prefix_length_desc(
            val_len,
            desc,
            term,
            &PrefixParentCtx {
                include_prefix_len,
                parent_units: term.framing.length_units,
                parent_enc: &parent_enc,
            },
        )
    }

    /// Writes sub-byte encoded text (`cb` bits per character), temporarily switching to the
    /// encoding's required bit order (e.g., MSBF) and restoring the prior bit order at byte boundaries.
    ///
    /// # Arguments
    /// - `text`: Unicode text to encode and emit.
    /// - `eff_enc`: Sub-byte `EncodingKind` (such as 5/6/7-bit encodings).
    /// - `cb`: Bit width per character (`1..=8`).
    /// - `encoding_error_policy_error`: When `true`, unmappable characters fail with an Unparse
    ///   Error (`UnmappableCharacterException`); when `false`, `sub_byte_replacement_code` is emitted.
    ///
    /// # Returns
    /// `Ok(())` once all characters in `text` are written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` for unmappable characters under `encodingErrorPolicy="error"`,
    /// or propagates bit-order / bitstream write errors.
    ///
    /// # Implementation Notes
    /// Sub-byte encodings such as 7-bit packed ASCII or 5/6-bit encodings require MSBF bit order on the
    /// wire. If the current writer bit order differs, `ensure_bit_order` switches temporarily and
    /// `set_bit_order(prev_bit_order)` restores it once the position returns to a byte boundary.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) — `dfdl:encodingErrorPolicy`
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Bit order
    pub(crate) fn write_sub_byte_text(
        &mut self,
        text: &str,
        eff_enc: &dfdl_core::encoding::EncodingKind,
        cb: usize,
        encoding_error_policy_error: bool,
    ) -> DFDLResult<()> {
        // Query the encoding's inherent bit order (e.g., MSBF for 5/6/7-bit packed charsets).
        let req_bo = dfdl_core::encoding::encoding_required_bit_order(eff_enc);
        let prev_bit_order = self.writer.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            // Flush/align bit order transition via `ensure_bit_order` before emitting sub-byte codes.
            self.ensure_bit_order(bo)?;
        }
        // Emit characters in a closure so the bit-order restoration check runs on both `Ok` and `Err`.
        let write_res = (|| -> DFDLResult<()> {
            for ch in text.chars() {
                let code = match dfdl_core::encoding::strict_sub_byte_code(ch, eff_enc) {
                    Some(c) => c,
                    None if encoding_error_policy_error => {
                        // Fail immediately under `encodingErrorPolicy="error"` on unrepresentable chars.
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::EncodingError,
                            &alloc::format!(
                                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                ch,
                                ch as u32,
                                eff_enc
                            ),
                        ));
                    }
                    // Substitute the encoding's replacement code under `encodingErrorPolicy="replace"`.
                    None => dfdl_core::encoding::sub_byte_replacement_code(eff_enc),
                };
                self.writer.write_bits(code, cb)?;
            }
            Ok(())
        })();
        // Only restore bit order cleanly without `ensure_bit_order` when aligned on a byte boundary.
        if switched_bo && self.writer.position().0.is_multiple_of(8) {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Encodes and writes a text prefix-length string, supporting both sub-byte and byte-aligned
    /// character sets and enforcing `dfdl:encodingErrorPolicy="error"`.
    ///
    /// # Arguments
    /// - `s`: Formatted (and optionally padded) prefix text string.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix length type.
    /// - `encoding_error_policy_error`: Whether unmappable characters raise an Unparse Error.
    ///
    /// # Returns
    /// `Ok(())` once `s` is written to `self.writer`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` on unmappable characters (when enabled) or writer I/O errors.
    pub(super) fn write_prefix_text_segment(
        &mut self,
        s: &str,
        eff_enc: &dfdl_core::encoding::EncodingKind,
        encoding_error_policy_error: bool,
    ) -> DFDLResult<()> {
        // Dispatch sub-byte character encodings bit-by-bit; byte-aligned encodings write full octets.
        if let Some(cb) = eff_enc.char_bits() {
            return self.write_sub_byte_text(s, eff_enc, cb, encoding_error_policy_error);
        }
        // Validate every character against `eff_enc` before encoding when error policy is strict.
        if encoding_error_policy_error {
            if let Some(ch) = dfdl_core::encoding::find_unmappable_char(s, eff_enc) {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::EncodingError,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_enc
                    ),
                ));
            }
        }
        let encoded = dfdl_core::encoding::try_encode_text_string(s, eff_enc)?;
        self.writer.write_bytes(&encoded)
    }

    /// Formats a prefix length integer into its unpadded text representation according to `desc`.
    ///
    /// Uses binary/octal/hex formatting when `desc.text_standard_base` is `2`, `8`, or `16`, or
    /// formats decimal integers using `desc.text_number_pattern` and `term`'s rounding mode when a
    /// pattern is present.
    ///
    /// # Arguments
    /// - `raw_val`: Non-negative integer length value to format.
    /// - `desc`: Prefix length descriptor supplying base and pattern settings.
    /// - `schema`: Compiled `SemanticSchema` used to look up `term`'s `text_format`.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    ///
    /// # Returns
    /// Unpadded numeric string ready for justification/padding and encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text numbers
    pub(super) fn format_prefix_text(
        raw_val: u64,
        desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
        schema: &SemanticSchema,
        term: &SemanticTerm,
    ) -> String {
        match desc.text_standard_base {
            // Non-decimal integer bases format without grouping separators or ICU patterns.
            Some(2) => alloc::format!("{:b}", raw_val),
            Some(8) => alloc::format!("{:o}", raw_val),
            Some(16) => alloc::format!("{:x}", raw_val),
            _ => {
                // Decimal base: apply ICU/DFDL `textNumberPattern` when specified on `prefixLengthType`.
                if let Some(ref pat) = desc.text_number_pattern {
                    let dec_sep = desc.effective_decimal_separator();
                    let grp_sep = desc.effective_grouping_separator();
                    dfdl_kernel::shared::numbers::format_text_number(
                        &dfdl_core::infoset::value::DfdlValue::UnsignedLong(raw_val),
                        Some(pat.as_str()),
                        dec_sep,
                        grp_sep,
                        None,
                        dfdl_kernel::shared::rounding::NumberRounding::from_text_format(
                            schema.term_text_format(term.id),
                        ),
                    )
                } else {
                    // Plain unpatterned base-10 integer string.
                    alloc::format!("{}", raw_val)
                }
            }
        }
    }

    /// Computes the actual encoded `(bits, chars)` wire footprint of a non-nested text prefix value.
    ///
    /// Used by the fixed-point solver in `resolve_prefix_raw_value_and_bounds` when
    /// `dfdl:prefixIncludesPrefixLength="yes"` and the prefix is text-represented (whose width can
    /// depend on padding, multi-byte encoding of digits/pad characters, or sub-byte fill bits).
    ///
    /// # Arguments
    /// - `raw_val`: Candidate prefix integer value (including prefix length).
    /// - `desc`: Text `PrefixLengthDescriptor` specifying units, pad kind, and pad character.
    /// - `schema`: Compiled `SemanticSchema` for `format_prefix_text`.
    /// - `term`: `SemanticTerm` owning the prefix.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix type.
    /// - `prefix_bits`: Nominal fixed width of the prefix field in bits.
    ///
    /// # Returns
    /// Tuple `(wire_bits, wire_chars)` emitted on the wire for `raw_val`.
    ///
    /// # Edge Cases
    /// - Under `lengthUnits="characters"` with `textPadKind="none"`, `wire_bits` is at least
    ///   `prefix_bits` because unused trailing bits are filled with `dfdl:fillByte`.
    /// - Multi-byte pad characters under `lengthUnits="characters"` can produce `wire_bits > prefix_bits`
    ///   when `pad_len * pad_b` exceeds `prefix_bits / 8`.
    /// - Under `lengthUnits="bytes"`, any byte remainder `rem % pad_b` smaller than one encoded `pad_char`
    ///   is filled with 1-byte `fillByte` octets, each counted as 1 character in `wire_chars`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:prefixIncludesPrefixLength`
    fn measure_prefix_text_wire_len(
        raw_val: u64,
        target: &PrefixFormatTarget<'_>,
        prefix_bits: usize,
    ) -> DFDLResult<(usize, usize)> {
        let PrefixFormatTarget {
            desc,
            schema,
            term,
            eff_enc,
        } = *target;
        let s = Self::format_prefix_text(raw_val, desc, schema, term);
        let is_pad_none = desc.text_pad_kind == Some(dfdl_sir::types::TextPadKind::None);
        let pad_c = desc.pad_char.unwrap_or(' ');
        let is_sub_byte = eff_enc.char_bits().is_some();
        let res = if desc.length_units == dfdl_sir::types::LengthUnits::Characters || is_sub_byte {
            // Compute nominal character count `target_chars` from `prefix_bits` and character width.
            let cb = eff_enc
                .char_bits()
                .unwrap_or_else(|| dfdl_core::encoding::encoding_char_width_bits(eff_enc))
                .max(1);
            let target_chars = prefix_bits
                .checked_div(cb)
                .unwrap_or_else(|| prefix_bits.div_ceil(8));
            let s_chars = s.chars().count();
            if is_pad_none {
                // `textPadKind="none"` fills remaining bits with `fillByte`, keeping total bits >= `prefix_bits`.
                let written_bits = if is_sub_byte {
                    s_chars.saturating_mul(cb)
                } else {
                    dfdl_core::encoding::try_encode_text_string(&s, eff_enc)?
                        .len()
                        .saturating_mul(8)
                };
                (prefix_bits.max(written_bits), target_chars.max(s_chars))
            } else if is_sub_byte {
                // Sub-byte encodings emit fixed `cb`-bit codes per character plus any trailing fill bits.
                let total_chars = target_chars.max(s_chars);
                (prefix_bits.max(total_chars.saturating_mul(cb)), total_chars)
            } else {
                // Multi-byte pad characters can expand `total_b` beyond `prefix_bits`.
                let pad_len = target_chars.saturating_sub(s_chars);
                let mut pb = [0u8; 4];
                let pad_b = dfdl_core::encoding::try_encode_text_string(
                    pad_c.encode_utf8(&mut pb),
                    eff_enc,
                )?
                .len();
                let total_b = dfdl_core::encoding::try_encode_text_string(&s, eff_enc)?
                    .len()
                    .saturating_add(pad_len.saturating_mul(pad_b));
                (total_b.saturating_mul(8), target_chars.max(s_chars))
            }
        } else {
            // Byte-length text prefix: fill/pad to `target_bytes = prefix_bits / 8`.
            let target_bytes = prefix_bits / 8;
            let s_bytes = dfdl_core::encoding::try_encode_text_string(&s, eff_enc)?.len();
            let actual_chars = if is_pad_none {
                // Under `textPadKind="none"`, each remaining byte is a 1-byte `fillByte`.
                s.chars()
                    .count()
                    .saturating_add(target_bytes.saturating_sub(s_bytes))
            } else {
                // Encode `pad_c` to count how many full pad characters fit in `target_bytes - s_bytes`.
                let mut pb = [0u8; 4];
                let pad_b = dfdl_core::encoding::try_encode_text_string(
                    pad_c.encode_utf8(&mut pb),
                    eff_enc,
                )?
                .len()
                .max(1);
                let rem = target_bytes.saturating_sub(s_bytes);
                let pad_slots = rem.checked_div(pad_b).unwrap_or(0);
                // Any leftover bytes smaller than one `pad_char` are emitted as 1-byte `fillByte`s.
                let fill_bytes = rem.checked_rem(pad_b).unwrap_or(0);
                s.chars()
                    .count()
                    .saturating_add(pad_slots)
                    .saturating_add(fill_bytes)
            };
            (prefix_bits, actual_chars)
        };
        Ok(res)
    }

    /// Emits a prefixed-length field (and any nested prefix-length header) according to `desc`.
    ///
    /// Orchestrates the full prefixed-length pipeline:
    /// 1. Resolves effective encoding, byte order, nominal `prefix_bits`, and `raw_val` (adding the
    ///    prefix's own width when `include_prefix_len` is `true` and validating `minInclusive`/
    ///    `maxInclusive` facets).
    /// 2. Recursively emits any nested `desc.nested` prefix header first.
    /// 3. Applies Mandatory Text Alignment (automatic fill or manual `NotByteAligned` check) and
    ///    temporarily switches to `desc.bit_order` when overridden on the prefix simpleType.
    /// 4. Emits either the pre-formatted nested text payload (plus sub-byte byte-rounding fill if
    ///    needed), a padded/justified text prefix, or a binary/packed/BCD prefix integer.
    /// 5. Restores the prior bit order cleanly on completion or failure.
    ///
    /// # Arguments
    /// - `val_len`: Payload length in `parent_units`.
    /// - `desc`: Resolved `PrefixLengthDescriptor` for the prefix simpleType.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `include_prefix_len`: Whether `dfdl:prefixIncludesPrefixLength="yes"` adds the prefix's
    ///   own length to `raw_val`.
    /// - `parent_units`: `dfdl:lengthUnits` of the prefixed element (`term` or outer prefix).
    /// - `parent_enc`: Effective `EncodingKind` of the prefixed element.
    ///
    /// # Returns
    /// `Ok(())` once the prefix (and any nested prefix) has been written.
    ///
    /// # Errors
    /// Propagates schema definition, facet-bound, alignment (`NotByteAligned`), encoding,
    /// implementation-limit, or bitstream write errors.
    ///
    /// # Edge Cases & Bit-Order Semantics
    /// - If `desc.bit_order` overrides the writer's current bit order, `ensure_bit_order` aligns/flushes
    ///   the transition before emitting the prefix and restores `prev_bit_order` afterward.
    /// - On error paths, `set_bit_order` is only called when `writer.position().0` is byte-aligned so a
    ///   partial byte is never corrupted during error unwinding.
    /// - Nested text prefixes emit their exact pre-formatted `prefix_text` without extra padding; if
    ///   `desc.length_units == Bytes` on a sub-byte charset, trailing bits to the next byte boundary are
    ///   padded with `desc.fill_byte` (falling back to `term`'s effective `fillByte`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    fn write_prefix_length_desc(
        &mut self,
        val_len: usize,
        desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        parent: &PrefixParentCtx<'_>,
    ) -> DFDLResult<()> {
        let PrefixParentCtx {
            include_prefix_len,
            parent_units,
            parent_enc,
        } = *parent;
        let is_text = desc.is_text();
        // Prefix simpleType properties (`encoding`, `byteOrder`) override the parent element when present.
        let eff_enc = *desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(term));
        let eff_bo = desc.byte_order.unwrap_or_else(|| self.eff_byte_order(term));
        let prefix_bits = desc.prefix_bits_for_encoding(&eff_enc);
        // Compute the numeric prefix value (including self-width if requested) and verify facets.
        let raw_val = self.resolve_prefix_raw_value_and_bounds(
            val_len,
            desc,
            term,
            &PrefixBoundsCtx {
                include_prefix_len,
                parent_units,
                parent_enc,
                eff_enc: &eff_enc,
                prefix_bits,
            },
        )?;
        // Emit any nested prefix-of-prefix before applying alignment or writing this prefix.
        let nested_text = self.emit_nested_prefix_length(
            raw_val,
            &PrefixMeasureTarget {
                desc,
                term,
                eff_enc: &eff_enc,
                prefix_bits,
            },
        )?;

        // Honor `prefixLengthType`'s own `alignment_bits`, `alignment_kind`, and `fill_byte`.
        let eff_align_kind = desc.effective_alignment_kind(term.framing.alignment_kind);
        let eff_fill = desc
            .fill_byte
            .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)));
        if let Some(ab) = desc.effective_alignment_bits() {
            let pos = self.writer.position().0;
            let rem = pos.checked_rem(ab).unwrap_or(0);
            if rem > 0 {
                if eff_align_kind == dfdl_sir::types::AlignmentKind::Automatic {
                    let fill = eff_fill?;
                    write_fill_padding(self.writer, fill, ab.saturating_sub(rem))?;
                } else {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::General,
                        &alloc::format!(
                            "Unparse Error: prefix length alignment not satisfied at bit {}",
                            pos.saturating_add(1)
                        ),
                    )
                    .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        // Apply automatic Mandatory Text Alignment before text-represented prefixes.
        if is_text && eff_align_kind == dfdl_sir::types::AlignmentKind::Automatic {
            let mta_bits = dfdl_core::encoding::encoding_mandatory_alignment_bits(eff_enc);
            if mta_bits > 1 {
                let rem = self.writer.position().0.checked_rem(mta_bits).unwrap_or(0);
                // Emit `mta_bits - rem` fill bits only when the writer is not yet MTA-aligned.
                if rem > 0 {
                    let fill = desc
                        .fill_byte
                        .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                    write_fill_padding(self.writer, fill, mta_bits.saturating_sub(rem))?;
                }
            }
        }
        let prev_bit_order = self.writer.bit_order();
        // Temporarily switch bit order when the prefix simpleType specifies an explicit override.
        let switched_bit_order = if let Some(pfx_bo) = desc.bit_order {
            if pfx_bo != prev_bit_order {
                self.ensure_bit_order(pfx_bo)?;
                true
            } else {
                false
            }
        } else {
            false
        };
        // Under manual alignment, reject unaligned text-prefix positions with `NotByteAligned`.
        if is_text && eff_align_kind == dfdl_sir::types::AlignmentKind::Manual {
            let mta_bits = dfdl_core::encoding::encoding_mandatory_alignment_bits(eff_enc);
            if mta_bits > 1 {
                let pos = self.writer.position().0;
                if !pos.is_multiple_of(mta_bits) {
                    // Restore `prev_bit_order` before returning the error if byte-aligned.
                    if switched_bit_order && self.writer.is_byte_aligned() {
                        self.writer.set_bit_order(prev_bit_order);
                    }
                    // DFDL diagnostics report 1-based bit positions (`pos + 1`).
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::General,
                        &alloc::format!(
                            "Unparse Error: charset not byte aligned: current bit position is {}",
                            pos.saturating_add(1)
                        ),
                    )
                    .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        // Emit the prefix payload inside a closure so bit-order restoration executes unconditionally.
        let write_res: DFDLResult<()> = (|| {
            if let Some(ref prefix_text) = nested_text {
                // Nested text prefixes already computed the exact unpadded text string; emit it directly.
                self.write_prefix_text_segment(
                    prefix_text,
                    &eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                // When the outer prefix measures its own text in bytes under a sub-byte charset,
                // pad trailing bits up to the next full byte boundary with `fillByte`.
                if desc.length_units == dfdl_sir::types::LengthUnits::Bytes {
                    if let Some(cb) = eff_enc.char_bits() {
                        let written_bits = prefix_text.chars().count().saturating_mul(cb.max(1));
                        let rem = written_bits
                            .div_ceil(8)
                            .saturating_mul(8)
                            .saturating_sub(written_bits);
                        if rem > 0 {
                            // Prefer the prefix descriptor's own `fillByte` over the parent term's.
                            let fill = desc.fill_byte.map_or_else(
                                || self.eff_fill_byte_value(term),
                                |b| Ok(u64::from(b)),
                            )?;
                            write_fill_padding(self.writer, fill, rem)?;
                        }
                    }
                }
            } else if is_text {
                // Non-nested text prefix: format, pad/justify, and encode.
                self.emit_prefix_text_payload(raw_val, desc, term, &eff_enc, prefix_bits)?;
            } else {
                // Binary prefix (`Binary`, `Packed`, `Bcd`, or `Ibm4690Packed`).
                self.emit_prefix_binary_payload(raw_val, desc, term, eff_bo, prefix_bits)?;
            }
            Ok(())
        })();
        // Restore previous bit order after writing; on error only touch `set_bit_order` at byte boundaries.
        if switched_bit_order {
            if write_res.is_ok() {
                self.ensure_bit_order(prev_bit_order)?;
            } else if self.writer.position().0.is_multiple_of(8) {
                self.writer.set_bit_order(prev_bit_order);
            }
        } else if is_text
            && eff_enc.required_bit_order().is_some()
            && self.writer.bit_order() != prev_bit_order
            && self.writer.position().0.is_multiple_of(8)
        {
            // Also restore if `write_sub_byte_text` switched bit order implicitly for the charset.
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Computes the raw integer value to write into a prefix field and checks its XSD facet bounds.
    ///
    /// Delegates to [`Self::resolve_prefix_raw_value_and_wire_len`] with a fresh memoization map
    /// so nested `dfdl:prefixIncludesPrefixLength="yes"` chains run in linear-like time rather than
    /// branching exponentially (`AUD2-F01`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:prefixIncludesPrefixLength`
    fn resolve_prefix_raw_value_and_bounds(
        &self,
        val_len: usize,
        desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        ctx: &PrefixBoundsCtx<'_>,
    ) -> DFDLResult<u64> {
        let mut memo = alloc::collections::BTreeMap::new();
        self.resolve_prefix_raw_value_and_wire_len(
            &PrefixResolveTarget {
                val_len,
                desc,
                term,
                ctx,
            },
            &mut memo,
        )
        .map(|(raw_val, _, _)| raw_val)
    }

    /// Computes only `desc`'s own encoded wire `(bits, chars)` for a nested outer prefix value
    /// (excluding any inner `desc.nested` prefix header).
    fn measure_nested_own_wire_len(
        raw_val: u64,
        target: &PrefixFormatTarget<'_>,
        prefix_bits: usize,
    ) -> DFDLResult<(usize, Option<usize>)> {
        let PrefixFormatTarget {
            desc,
            schema,
            term,
            eff_enc,
        } = *target;
        if !desc.is_text() {
            return Ok((prefix_bits, None));
        }
        let cb = eff_enc
            .char_bits()
            .unwrap_or_else(|| dfdl_core::encoding::encoding_char_width_bits(eff_enc))
            .max(1);
        let outer_txt = Self::format_prefix_text(raw_val, desc, schema, term);
        if eff_enc.char_bits().is_some() {
            let c = outer_txt.chars().count();
            let raw_bits = c.saturating_mul(cb);
            let ob = if desc.length_units == dfdl_sir::types::LengthUnits::Bytes {
                raw_bits.div_ceil(8).saturating_mul(8)
            } else {
                raw_bits
            };
            Ok((ob, Some(c)))
        } else {
            let encoded = dfdl_core::encoding::try_encode_text_string(&outer_txt, eff_enc)?;
            Ok((
                encoded.len().saturating_mul(8),
                Some(outer_txt.chars().count()),
            ))
        }
    }

    /// Single-pass solver returning `(raw_val, total_wire_bits, uniform_chars)` for `desc` and
    /// any nested `desc.nested` prefix chain, avoiding duplicate exponential recursion (`AUD2-F01`).
    ///
    /// `uniform_chars` is `Some(total_chars)` only when `desc` and every nested level beneath it
    /// are text-represented with encoding equal to `ctx.parent_enc` (by transitivity of `==`).
    fn resolve_prefix_raw_value_and_wire_len(
        &self,
        target: &PrefixResolveTarget<'_>,
        memo: &mut alloc::collections::BTreeMap<(usize, usize), (usize, Option<usize>)>,
    ) -> DFDLResult<(u64, usize, Option<usize>)> {
        let PrefixResolveTarget {
            val_len,
            desc,
            term,
            ctx,
        } = *target;
        let PrefixBoundsCtx {
            include_prefix_len,
            parent_units,
            parent_enc,
            eff_enc,
            prefix_bits,
        } = *ctx;
        let is_text = desc.is_text();
        let parent_cb = dfdl_core::encoding::encoding_char_width_bits(parent_enc);
        let eff_cb = eff_enc
            .char_bits()
            .unwrap_or_else(|| dfdl_core::encoding::encoding_char_width_bits(eff_enc))
            .max(1);
        // Variable-width character encodings (`UTF-8`, variable `UTF-16`) must count characters
        // directly when `parent_units == Characters` and the prefix shares `parent_enc`.
        let parent_is_var_chars = parent_enc.is_variable_width()
            || (parent_enc.is_utf16()
                && term.framing.utf16_width == dfdl_sir::types::Utf16Width::Variable);
        // Converts a bit width to `parent_units`, rejecting non-exact byte or character multiples.
        let units_from_bits = |bits: usize| -> DFDLResult<usize> {
            match parent_units {
                dfdl_sir::types::LengthUnits::Bits => Ok(bits),
                dfdl_sir::types::LengthUnits::Bytes => {
                    if !bits.is_multiple_of(8) {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of 8 bits for dfdl:lengthUnits=\"bytes\" (prefixLengthType '{}')",
                                bits, desc.name
                            ),
                        ));
                    }
                    Ok(bits / 8)
                }
                dfdl_sir::types::LengthUnits::Characters => {
                    if parent_cb == 0 || !bits.is_multiple_of(parent_cb) {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                                bits, parent_cb, desc.name
                            ),
                        ));
                    }
                    Ok(bits.checked_div(parent_cb).unwrap_or(0))
                }
            }
        };
        // Uses exact character counts for variable-width charsets when encodings match; otherwise uses `units_from_bits`.
        let units_from_wire = |bits: usize, chars: Option<usize>| -> DFDLResult<usize> {
            if parent_units == dfdl_sir::types::LengthUnits::Characters
                && parent_is_var_chars
                && *eff_enc == *parent_enc
            {
                if let Some(ch) = chars {
                    return Ok(ch);
                }
            }
            units_from_bits(bits)
        };
        let same_enc_as_parent = is_text && *eff_enc == *parent_enc;

        // Evaluates nested inner prefix `(inner_bits, inner_chars)` once per `(inner_ptr, inner_val)`.
        let mut measure_inner = |inner_desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
                                 own_bits: usize,
                                 own_chars: Option<usize>|
         -> DFDLResult<(usize, Option<usize>)> {
            let inner_val = match desc.length_units {
                dfdl_sir::types::LengthUnits::Bits => own_bits,
                dfdl_sir::types::LengthUnits::Bytes => own_bits.div_ceil(8),
                dfdl_sir::types::LengthUnits::Characters => {
                    own_chars.unwrap_or_else(|| own_bits.checked_div(eff_cb).unwrap_or(0))
                }
            };
            let key = (inner_desc as *const _ as usize, inner_val);
            if let Some(&cached) = memo.get(&key) {
                return Ok(cached);
            }
            let inner_enc = inner_desc.encoding.as_ref().unwrap_or(eff_enc);
            let inner_prefix_bits = inner_desc.prefix_bits_for_encoding(inner_enc);
            let (_, inner_bits, inner_chars) = self.resolve_prefix_raw_value_and_wire_len(
                &PrefixResolveTarget {
                    val_len: inner_val,
                    desc: inner_desc,
                    term,
                    ctx: &PrefixBoundsCtx {
                        include_prefix_len: desc.prefix_includes_prefix_length,
                        parent_units: desc.length_units,
                        parent_enc: eff_enc,
                        eff_enc: inner_enc,
                        prefix_bits: inner_prefix_bits,
                    },
                },
                memo,
            )?;
            let pair = (inner_bits, inner_chars);
            memo.insert(key, pair);
            Ok(pair)
        };

        let (raw_val, total_bits, total_chars) = if let Some(ref inner_desc) = desc.nested {
            if include_prefix_len {
                if !is_text {
                    // Binary outer prefix width is fixed; solve nested inner header once.
                    let (inner_bits, _) = measure_inner(inner_desc, prefix_bits, None)?;
                    let total_bits = inner_bits.saturating_add(prefix_bits);
                    let self_units = units_from_wire(total_bits, None)?;
                    (
                        (val_len.saturating_add(self_units)) as u64,
                        total_bits,
                        None,
                    )
                } else {
                    // Text outer prefix: fixed-point with memoized inner header measurements.
                    let mut total_val = val_len;
                    let mut converged = false;
                    let mut last_bits = 0usize;
                    let mut last_chars: Option<usize> = None;
                    for _ in 0..8 {
                        let (own_bits, own_chars) = Self::measure_nested_own_wire_len(
                            total_val as u64,
                            &PrefixFormatTarget {
                                desc,
                                schema: self.core.schema,
                                term,
                                eff_enc,
                            },
                            prefix_bits,
                        )?;
                        let (inner_bits, inner_chars) =
                            measure_inner(inner_desc, own_bits, own_chars)?;
                        let cand_bits = inner_bits.saturating_add(own_bits);
                        let cand_chars = if same_enc_as_parent {
                            inner_chars.zip(own_chars).map(|(a, b)| a.saturating_add(b))
                        } else {
                            None
                        };
                        let self_units = units_from_wire(cand_bits, cand_chars)?;
                        let next_total = val_len.saturating_add(self_units);
                        last_bits = cand_bits;
                        last_chars = cand_chars;
                        if next_total == total_val {
                            converged = true;
                            break;
                        }
                        total_val = next_total;
                    }
                    if !converged {
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::General,
                            &alloc::format!(
                                "Unparse Error: Non-convergent prefixIncludesPrefixLength='yes' length for prefixLengthType '{}'",
                                desc.name
                            ),
                        ));
                    }
                    (total_val as u64, last_bits, last_chars)
                }
            } else {
                let raw = val_len as u64;
                let (own_bits, own_chars) = Self::measure_nested_own_wire_len(
                    raw,
                    &PrefixFormatTarget {
                        desc,
                        schema: self.core.schema,
                        term,
                        eff_enc,
                    },
                    prefix_bits,
                )?;
                let (inner_bits, inner_chars) = measure_inner(inner_desc, own_bits, own_chars)?;
                let total_bits = inner_bits.saturating_add(own_bits);
                let total_chars = if same_enc_as_parent {
                    inner_chars.zip(own_chars).map(|(a, b)| a.saturating_add(b))
                } else {
                    None
                };
                (raw, total_bits, total_chars)
            }
        } else if include_prefix_len {
            if is_text {
                // Non-nested text prefix: iterate until `total_val == val_len + self_units` converges.
                let mut total_val = val_len;
                let mut converged = false;
                let mut last_bits = prefix_bits;
                let mut last_chars: Option<usize> = None;
                for _ in 0..6 {
                    let (actual_bits, actual_chars) = Self::measure_prefix_text_wire_len(
                        total_val as u64,
                        &PrefixFormatTarget {
                            desc,
                            schema: self.core.schema,
                            term,
                            eff_enc,
                        },
                        prefix_bits,
                    )?;
                    let matched_chars = same_enc_as_parent.then_some(actual_chars);
                    let self_units = units_from_wire(actual_bits, matched_chars)?;
                    let next_total = val_len.saturating_add(self_units);
                    last_bits = actual_bits;
                    last_chars = matched_chars;
                    if next_total == total_val {
                        converged = true;
                        break;
                    }
                    total_val = next_total;
                }
                if !converged {
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::General,
                        &alloc::format!(
                            "Unparse Error: Non-convergent prefixIncludesPrefixLength='yes' length for prefixLengthType '{}'",
                            desc.name
                        ),
                    ));
                }
                (total_val as u64, last_bits, last_chars)
            } else {
                // Non-nested fixed-width binary prefix: add `prefix_bits` converted to `parent_units`.
                let prefix_units = units_from_bits(prefix_bits)?;
                (
                    (val_len as u64).saturating_add(prefix_units as u64),
                    prefix_bits,
                    None,
                )
            }
        } else {
            let raw = val_len as u64;
            if is_text {
                let (actual_bits, actual_chars) = Self::measure_prefix_text_wire_len(
                    raw,
                    &PrefixFormatTarget {
                        desc,
                        schema: self.core.schema,
                        term,
                        eff_enc,
                    },
                    prefix_bits,
                )?;
                (raw, actual_bits, same_enc_as_parent.then_some(actual_chars))
            } else {
                (raw, prefix_bits, None)
            }
        };

        // Enforce XSD `maxInclusive` facet if declared on the `prefixLengthType` simpleType.
        if let Some(max) = desc.max_inclusive {
            if i128::from(raw_val) > i128::from(max) {
                let name = self
                    .path_stack
                    .last()
                    .map(|(seg, _, _)| *seg)
                    .or_else(|| self.current_path.last_step().map(|s| s.raw_target()))
                    .unwrap_or(term.name.local_name.as_str());
                let msg = alloc::format!(
                    "Unparse Error: failed check {name} ({raw_val}) facet maxInclusive ({max})"
                );
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::General, &msg));
            }
        }
        // Enforce XSD `minInclusive` facet if declared on the `prefixLengthType` simpleType.
        if let Some(min) = desc.min_inclusive {
            if i128::from(raw_val) < i128::from(min) {
                let name = self
                    .path_stack
                    .last()
                    .map(|(seg, _, _)| *seg)
                    .or_else(|| self.current_path.last_step().map(|s| s.raw_target()))
                    .unwrap_or(term.name.local_name.as_str());
                let msg = alloc::format!(
                    "Unparse Error: failed check {name} ({raw_val}) facet minInclusive ({min})"
                );
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::General, &msg));
            }
        }
        Ok((raw_val, total_bits, total_chars))
    }

    /// Emits a nested `prefixLengthType` header when `desc.nested` is `Some`.
    ///
    /// Supports both text and binary outer prefixes (including binary-in-binary and
    /// `lengthUnits="bits"` nesting, bounded at compile time to depth 8 with cycle detection).
    /// Formats any outer text prefix (checking character representability under
    /// `encodingErrorPolicy="error"`), computes the outer prefix's own length in
    /// `desc.length_units`, and recursively calls `write_prefix_length_desc` for `nested_desc`.
    ///
    /// # Arguments
    /// - `raw_val`: Resolved outer prefix integer value.
    /// - `desc`: Outer `PrefixLengthDescriptor` whose `nested` field is inspected.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `eff_enc`: Effective `EncodingKind` of the outer prefix.
    /// - `prefix_bits`: Nominal bit width of the outer prefix.
    ///
    /// # Returns
    /// `Ok(Some(formatted_outer_text))` when `desc` is text-represented and nested (so the caller
    /// writes that exact string without reformatting), or `Ok(None)` when binary or non-nested.
    ///
    /// # Errors
    /// Returns `Unparse` for unmappable characters under `encodingErrorPolicy="error"`, or
    /// `SchemaDefinition` when binary outer prefixes specify `lengthUnits="characters"` or
    /// non-byte-aligned `lengthUnits="bytes"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Nested prefix length types
    fn emit_nested_prefix_length(
        &mut self,
        raw_val: u64,
        target: &PrefixMeasureTarget<'_>,
    ) -> DFDLResult<Option<String>> {
        let PrefixMeasureTarget {
            desc,
            term,
            eff_enc,
            prefix_bits,
        } = *target;
        let is_text = desc.is_text();
        let mut nested_text: Option<String> = None;
        if let Some(ref nested_desc) = desc.nested {
            if is_text {
                let prefix_text = Self::format_prefix_text(raw_val, desc, self.core.schema, term);
                // Check representability of the formatted outer prefix text before emitting the nested header.
                if term.framing.encoding_error_policy_error {
                    if eff_enc.char_bits().is_some() {
                        // Sub-byte encodings validate each character against `strict_sub_byte_code`.
                        if let Some(ch) = prefix_text.chars().find(|&c| {
                            dfdl_core::encoding::strict_sub_byte_code(c, eff_enc).is_none()
                        }) {
                            return Err(DFDLError::unparse(dfdl_core::UnparseKind::EncodingError,
                                &alloc::format!(
                                    "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                    ch,
                                    ch as u32,
                                    eff_enc
                                ),
                            ));
                        }
                    } else if let Some(ch) =
                        dfdl_core::encoding::find_unmappable_char(&prefix_text, eff_enc)
                    {
                        // Byte-aligned encodings validate via `find_unmappable_char`.
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::EncodingError,
                            &alloc::format!(
                                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                ch,
                                ch as u32,
                                eff_enc
                            ),
                        ));
                    }
                }
                // Measure the outer text prefix's encoded size in `desc.length_units` for the nested prefix.
                let inner_len = if let Some(cb) = eff_enc.char_bits() {
                    let cb = cb.max(1);
                    match desc.length_units {
                        dfdl_sir::types::LengthUnits::Characters => prefix_text.chars().count(),
                        // Sub-byte byte-length prefixes round up partial trailing bits to whole bytes.
                        dfdl_sir::types::LengthUnits::Bytes => {
                            prefix_text.chars().count().saturating_mul(cb).div_ceil(8)
                        }
                        dfdl_sir::types::LengthUnits::Bits => {
                            prefix_text.chars().count().saturating_mul(cb)
                        }
                    }
                } else {
                    let encoded =
                        dfdl_core::encoding::try_encode_text_string(&prefix_text, eff_enc)?;
                    match desc.length_units {
                        dfdl_sir::types::LengthUnits::Characters => prefix_text.chars().count(),
                        dfdl_sir::types::LengthUnits::Bytes => encoded.len(),
                        dfdl_sir::types::LengthUnits::Bits => encoded.len().saturating_mul(8),
                    }
                };
                // Emit the nested inner prefix first, passing outer `prefixIncludesPrefixLength` and units.
                self.write_prefix_length_desc(
                    inner_len,
                    nested_desc,
                    term,
                    &PrefixParentCtx {
                        include_prefix_len: desc.prefix_includes_prefix_length,
                        parent_units: desc.length_units,
                        parent_enc: eff_enc,
                    },
                )?;
                // Return formatted outer text so `write_prefix_length_desc` writes the exact measured string.
                nested_text = Some(prefix_text);
            } else {
                // Binary outer prefix with a text nested prefix: pass outer `prefix_bits` in `desc.length_units`.
                let inner_len = match desc.length_units {
                    dfdl_sir::types::LengthUnits::Bits => prefix_bits,
                    dfdl_sir::types::LengthUnits::Bytes => {
                        // Byte-measured binary outer prefixes must have a multiple-of-8 bit width.
                        if !prefix_bits.is_multiple_of(8) {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::NotByteAligned,
                                &alloc::format!(
                                    "Schema Definition Error: Binary prefix length ({} bits) is not byte-aligned for dfdl:lengthUnits='bytes' (prefixLengthType '{}')",
                                    prefix_bits, desc.name
                                ),
                            ));
                        }
                        prefix_bits / 8
                    }
                    dfdl_sir::types::LengthUnits::Characters => {
                        // Binary prefixes have no character width; `lengthUnits="characters"` is an SDE.
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: Binary prefixLengthType '{}' cannot use dfdl:lengthUnits='characters'",
                                desc.name
                            ),
                        ));
                    }
                };
                // Recurse to write the nested text prefix describing the binary outer prefix's length.
                self.write_prefix_length_desc(
                    inner_len,
                    nested_desc,
                    term,
                    &PrefixParentCtx {
                        include_prefix_len: desc.prefix_includes_prefix_length,
                        parent_units: desc.length_units,
                        parent_enc: eff_enc,
                    },
                )?;
            }
        }
        Ok(nested_text)
    }
}
