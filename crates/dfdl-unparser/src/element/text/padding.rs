//! Padded text encoding, justification, and truncation during unparsing.

extern crate alloc;
use alloc::string::String;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_kernel::shared::framing::check_raw_byte_pad_encoding;
use dfdl_sir::semantic::{SemanticTerm, TextFormatPlan};
use dfdl_sir::types::{
    LengthKind, LengthUnits, TextJustification, TextPadKind, TextTrimKind, Utf16Width,
};

use super::encoding_helpers::*;

impl<'a> UnparserEngine<'a> {
    /// Encodes and writes `s` with DFDL text alignment, padding, justification, and optional
    /// truncation for byte-oriented and multi-byte encodings.
    ///
    /// Handles three framing categories:
    /// 1. **Variable-length kinds** (`Delimited`, `Prefixed`, `Pattern`, `EndOfParent`) with
    ///    `textPadKind="padChar"`: pads up to `textOutputMinLength` (or `xs:minLength`/`xs:length`
    ///    for `xs:string`/`xs:hexBinary`).
    /// 2. **Specified-length kinds** (`Explicit`, or `Implicit` for `xs:string`): enforces exact
    ///    character, byte, or bit target length via `padChar` justification, `fillByte` fill
    ///    (`textPadKind="none"`), or whole-character truncation (`truncateSpecifiedLengthString`),
    ///    followed by any sub-byte trailing `fillByte` bits when `lengthUnits="bits"`.
    /// 3. **Unpadded fallback**: encodes and writes `s` directly.
    ///
    /// # Padding & Truncation Invariants
    ///
    /// - Under `lengthKind="delimited"` with no minimum length and UTF-8 (or ASCII text in an
    ///   ASCII-superset encoding), bytes are written directly without intermediate allocation.
    /// - Under `textPadKind="none"` with `lengthUnits="characters"`, variable-width encodings
    ///   (including UTF-16 with `utf16Width="variable"`) cannot determine a fixed per-character
    ///   fill byte count and therefore raise an `Unparse` error when shorter than target length.
    /// - Under `lengthUnits="bits"` with byte-oriented encodings, whole bytes hold text and the
    ///   final `target_len % 8` bits are emitted via `write_fill_padding`.
    /// - Post-truncation re-padding handles boundary cases where dropping a surrogate pair or
    ///   multi-byte character leaves `1..(char_width - 1)` unused units/bytes short of `target_len`.
    ///
    /// # Edge Cases
    ///
    /// - **Raw-byte pad entities (`%#rXX;`)**: Supported only when the encoding's code unit is
    ///   `<= 8` bits (`check_raw_byte_pad_encoding`); rejected with `SchemaDefinition` for UTF-16
    ///   and UTF-32.
    /// - **HexBinary minimum length**: `xs:hexBinary` never uses character-unit
    ///   `textOutputMinLength`; it always resolves minimum length via `xs:minLength` / `xs:length`
    ///   facets and pads in `lengthUnits` bytes/bits.
    /// - **Center justification on overflow**: Raises `Unparse` error when truncation is needed
    ///   because DFDL forbids truncating a center-justified string.
    ///
    /// # Arguments
    ///
    /// - `s`: Text payload (already escaped and checked for unmappable characters when called
    ///   from `unparse_text_value_for_type_with_trunc`).
    /// - `val`: Original infoset value, used to select type-specific pad characters,
    ///   justification, and min-length rules (`xs:string`/`xs:hexBinary` vs scalar types).
    /// - `term`: Semantic schema term providing framing, padding, and facet metadata.
    /// - `emit_facet_warnings`: When `true`, records a non-fatal Schema Definition Warning if a
    ///   `lengthKind="explicit"` length conflicts with `xs:length`, `xs:minLength`, or `xs:maxLength`.
    ///   Set to `false` when unparsing nil values.
    /// - `allow_truncate`: Whether `truncateSpecifiedLengthString="yes"` is permitted; `false`
    ///   when writing nil representations.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all aligned, padded, or truncated content and trailing fill bits are written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `lengthKind="implicit"` on `xs:string`
    /// lacks `xs:length`/`xs:maxLength`, or when a raw-byte pad entity (`%#rXX;`) is paired with
    /// a multi-byte encoding (`> 8`-bit code unit).
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - `textPadKind="none"` under `lengthUnits="characters"` encounters a short string in a
    ///   variable-width encoding (e.g. UTF-8, or UTF-16 with `utf16Width="variable"`).
    /// - An element exceeds its specified length and truncation is disallowed or `Center`
    ///   justification is active.
    /// - Pad character encoding fails under `encodingErrorPolicy="error"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Mandatory text alignment and `fillByte`)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="implicit"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="explicit"`)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text padding, justification, `textOutputMinLength`, and truncation)
    pub(crate) fn write_padded_text_with_trunc(
        &mut self,
        mut s: alloc::borrow::Cow<'_, str>,
        val: &DfdlValue,
        term: &SemanticTerm,
        emit_facet_warnings: bool,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        // Delegate sub-byte encodings (char width < 8 bits) before byte-oriented alignment.
        let eff_encoding = self.eff_encoding(term);
        if let Some(cb) = self.eff_encoding_char_bits(term) {
            return self.unparse_sub_byte_text(&s, val, term, cb, allow_truncate);
        }
        // DFDL §12.1: Align to Mandatory Text Alignment boundary before emitting text content.
        self.align_for_delimiter(term)?;

        // Query resolved framing properties from the term and schema plans.
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let enc_err_policy = term.framing.encoding_error_policy_error;

        // Fast path for delimited elements that require neither padding nor transcoding:
        // when `has_min_len` is `false` and the encoding preserves UTF-8 / ASCII bytes verbatim,
        // `s.as_bytes()` can be written straight to `self.writer` with zero extra allocations.
        let has_min_len = eff_pad_kind == TextPadKind::PadChar
            && match val {
                // `xs:string` and `xs:hexBinary` derive minimum length from XSD facets.
                DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                    .eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .is_some_and(|n| n > 0),
                // Scalar numbers, booleans, and calendars use `dfdl:textOutputMinLength`.
                _ => term.framing.text_output_min_length > 0,
            };
        // UTF-8 strings or pure-ASCII strings in ASCII-superset encodings match `s.as_bytes()` verbatim.
        if eff_len_kind == LengthKind::Delimited
            && !has_min_len
            && (eff_encoding.is_utf8() || (s.is_ascii() && eff_encoding.is_ascii_superset()))
        {
            return self.writer.write_bytes(s.as_bytes());
        }

        // Resolve pad specification: either a raw byte entity (`%#rXX;`) or a Unicode character.
        let pad_str = pad_char_for_value(self.schema, term, val);
        let pad_raw_byte = dfdl_core::expr::properties::parse_raw_byte_entity(pad_str);
        // Use NUL as a dummy `char` when `pad_raw_byte` is `Some` so `pad_char_str` stays initialized;
        // raw-byte branches never read `pad_ch` or `pad_char_str`.
        let pad_ch = if pad_raw_byte.is_some() {
            '\0'
        } else {
            // Fall back to ASCII space `' '` if the resolved pad string is empty.
            pad_str.chars().next().unwrap_or(' ')
        };
        // Encode `pad_ch` once into a 4-byte stack UTF-8 buffer for `check_unmappable_text`.
        let mut pad_char_buf = [0u8; 4];
        let pad_char_str = pad_ch.encode_utf8(&mut pad_char_buf);

        let is_chars = term.framing.length_units == LengthUnits::Characters;
        let justification = TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
        let utf16_width = term.framing.utf16_width;
        // Under `textJustification="none"` (or left-ish defaults), `textTrimKind="head"` places
        // padding at the head (leading side) so a symmetrical head-trimming parser strips it.
        let pad_head = term.framing.text_trim_kind == TextTrimKind::Head;

        // DFDL §13.2.1: textOutputMinLength applies ONLY to numbers/booleans/calendars;
        // xs:string / xs:hexBinary use xs:minLength / xs:length facets.
        let min_unparse_len = match val {
            // Prefer `xs:minLength` over `xs:length` when computing variable-length minimum width.
            DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                .eff_facets_min_length(term)
                .or_else(|| self.eff_facets_length(term))
                .unwrap_or(0),
            // Non-string/non-hexBinary simple types read `dfdl:textOutputMinLength` directly.
            _ => term.framing.text_output_min_length,
        };
        // Variable-length framing kinds apply minimum-length padding only when `textPadKind="padChar"`.
        if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) && eff_pad_kind == TextPadKind::PadChar
            && min_unparse_len > 0
        {
            // DFDL §13.2.1: `textOutputMinLength` is always measured in characters for Delimited,
            // Pattern, and EndOfParent (except `xs:hexBinary`), whereas `Prefixed` honors `lengthUnits`.
            let text_output_min_len_in_chars = !matches!(val, DfdlValue::HexBinary(_))
                && matches!(
                    eff_len_kind,
                    LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                );
            let target_len = min_unparse_len;
            if is_chars || text_output_min_len_in_chars {
                // Character-unit minimum padding path: compare in DFDL character units so fixed-width
                // UTF-16 surrogate pairs count as 2 units when `utf16Width="fixed"`.
                let char_count = dfdl_char_count(&s, &eff_encoding, utf16_width);
                if char_count < target_len {
                    let pad_count = target_len.saturating_sub(char_count);
                    if let Some(rb) = pad_raw_byte {
                        // Raw byte pad entities require single-byte code unit encodings and byte assembly,
                        // so transcode `s` first and justify `[rb]` bytes around it.
                        check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                        let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                            &s,
                            eff_encoding,
                            utf16_width == dfdl_sir::common::Utf16Width::Variable,
                        );
                        let padded_bytes = self.build_justified_bytes(
                            &encoded,
                            &[rb],
                            pad_count,
                            justification,
                            pad_head,
                            term,
                        )?;
                        self.writer.write_bytes(&padded_bytes)?;
                        return Ok(());
                    }
                    // Validate pad character encodability before building the padded string.
                    check_unmappable_text(pad_char_str, &eff_encoding, enc_err_policy)?;
                    // Pre-allocate assuming worst-case 4 UTF-8 bytes per pad character, then fall
                    // through with owned `s` so the unpadded tail encodes and writes it once.
                    let mut padded =
                        String::with_capacity(s.len().saturating_add(pad_count.saturating_mul(4)));
                    append_justified_chars(
                        &mut padded,
                        &s,
                        pad_ch,
                        pad_count,
                        justification,
                        pad_head,
                    );
                    s = alloc::borrow::Cow::Owned(padded);
                }
            } else {
                // Byte/bit-unit minimum padding path (used by `Prefixed` with `bytes`/`bits` or `hexBinary`).
                let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                    &s,
                    eff_encoding,
                    utf16_width == dfdl_sir::common::Utf16Width::Variable,
                );
                // Compute exact whole bytes and trailing sub-byte bits for `lengthUnits="bits"` (`AUD-M09`).
                let (target_bytes, rem_bits) = match term.framing.length_units {
                    LengthUnits::Bits => (target_len / 8, target_len % 8),
                    _ => (target_len, 0),
                };
                if encoded.len() < target_bytes {
                    // Encode the pad character (or raw byte entity) and justify up to `target_bytes`,
                    // placing any sub-character remainder in `fillByte`.
                    let pad_bytes =
                        encode_pad_bytes_for_unparse(pad_str, &eff_encoding, enc_err_policy)?;
                    let pad_len = target_bytes.saturating_sub(encoded.len());
                    let padded_bytes = self.build_justified_bytes(
                        &encoded,
                        &pad_bytes,
                        pad_len,
                        justification,
                        pad_head,
                        term,
                    )?;
                    self.writer.write_bytes(&padded_bytes)?;
                    if rem_bits > 0 {
                        let fill = self.eff_fill_byte_value(term)? as u8;
                        let bits_val = if self.writer.bit_order()
                            == dfdl_core::io::BitOrder::MostSignificantBitFirst
                        {
                            u64::from(fill >> (8usize.saturating_sub(rem_bits)))
                        } else {
                            u64::from(fill & ((1u8 << rem_bits).saturating_sub(1)))
                        };
                        self.writer.write_bits(bits_val, rem_bits)?;
                    }
                    return Ok(());
                } else if encoded.len() == target_bytes && rem_bits > 0 {
                    self.writer.write_bytes(&encoded)?;
                    let fill = self.eff_fill_byte_value(term)? as u8;
                    let bits_val = if self.writer.bit_order()
                        == dfdl_core::io::BitOrder::MostSignificantBitFirst
                    {
                        u64::from(fill >> (8usize.saturating_sub(rem_bits)))
                    } else {
                        u64::from(fill & ((1u8 << rem_bits).saturating_sub(1)))
                    };
                    self.writer.write_bits(bits_val, rem_bits)?;
                    return Ok(());
                }
            }
        }

        // Fixed/specified-length framing (`lengthKind="explicit"`, or `implicit` on `xs:string`).
        if eff_len_kind == LengthKind::Explicit
            || (eff_len_kind == LengthKind::Implicit && matches!(val, DfdlValue::String(_)))
        {
            // Explicit length may return `None` if an expression/unbounded rule defers length;
            // implicit `xs:string` requires an `xs:length` or `xs:maxLength` facet (DFDL-12-054R).
            // Resolve target length in schema-declared units (`characters`, `bits`, or `bytes`).
            let resolved_len = if eff_len_kind == LengthKind::Explicit {
                // Explicit lengths may be static constants or dynamic DFDL expressions.
                self.resolve_explicit_length(term)?
            } else {
                // Implicit `xs:string` length comes from `xs:maxLength` or `xs:length` facet.
                Some(term.implicit_string_length().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
                    )
                })?)
            };
            if let Some(target_len) = resolved_len {
                // Convert bit lengths to whole bytes for facet range warning comparisons.
                let eff_len = match term.framing.length_units {
                    LengthUnits::Bits => target_len.checked_div(8).unwrap_or(0),
                    _ => target_len,
                };
                // Emit non-fatal Schema Definition Warnings when explicit length conflicts with XSD facets.
                // Exact `xs:length` takes precedence over `xs:minLength`/`xs:maxLength`; warnings are
                // deduplicated in `self.warnings`. Implicit strings derive length from the facets
                // themselves, so facet mismatch checks only apply to `LengthKind::Explicit`.
                if emit_facet_warnings && eff_len_kind == LengthKind::Explicit {
                    if let Some(fl) = self.eff_facets_length(term) {
                        // Exact `xs:length` facet mismatch check.
                        if eff_len != fl {
                            let w = alloc::format!(
                                "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet length ({})",
                                eff_len, fl
                            );
                            // Avoid repeating identical warnings on repeated/array elements.
                            if !self.diagnostics.warnings.contains(&w) {
                                self.diagnostics.warnings.push(w);
                            }
                        }
                    } else {
                        // Check lower bound against `xs:minLength` facet when no exact `xs:length` exists.
                        if let Some(min_l) = self.eff_facets_min_length(term) {
                            if eff_len < min_l {
                                let w = alloc::format!(
                                    "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet minLength ({})",
                                    eff_len, min_l
                                );
                                // Deduplicate `minLength` facet warnings across iterations.
                                if !self.diagnostics.warnings.contains(&w) {
                                    self.diagnostics.warnings.push(w);
                                }
                            }
                        }
                        // Check upper bound against `xs:maxLength` facet when no exact `xs:length` exists.
                        if let Some(max_l) = self.eff_facets_max_length(term) {
                            if eff_len > max_l {
                                let w = alloc::format!(
                                    "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet maxLength ({})",
                                    eff_len, max_l
                                );
                                // Deduplicate `maxLength` facet warnings across iterations.
                                if !self.diagnostics.warnings.contains(&w) {
                                    self.diagnostics.warnings.push(w);
                                }
                            }
                        }
                    }
                }
                if is_chars {
                    // Specified length measured in DFDL characters.
                    let char_count = dfdl_char_count(&s, &eff_encoding, utf16_width);
                    if char_count < target_len {
                        // Under-length character path: pad or fill up to `target_len` DFDL characters.
                        let pad_count = target_len.saturating_sub(char_count);
                        if eff_pad_kind == TextPadKind::None {
                            // With `textPadKind="none"`, `ElementUnused` fill bytes only have a well-defined
                            // byte count per missing character in fixed-width encodings; both
                            // inherently variable encodings (UTF-8) and `utf16Width="variable"` reject
                            // under-length character padding without a `padChar`.
                            let is_var_width = eff_encoding.is_variable_width()
                                || (eff_encoding.is_utf16() && utf16_width == Utf16Width::Variable);
                            if is_var_width {
                                // Cannot infer byte width for missing variable-width characters without `padChar`.
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Unparse,
                                    &alloc::format!(
                                        "Unparse Error: textPadKind is 'none' and string length ({}) is shorter than explicit character length ({})",
                                        char_count, target_len
                                    ),
                                ));
                            }
                            // Emit encoded payload followed by `pad_count * fill_unit_bytes` raw `fillByte`s.
                            let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                                &s,
                                eff_encoding,
                                utf16_width == dfdl_sir::common::Utf16Width::Variable,
                            );
                            let rem_bytes =
                                pad_count.saturating_mul(fill_unit_bytes(&eff_encoding));
                            let fill = self.eff_fill_byte_value(term)? as u8;
                            self.writer.write_bytes(&encoded)?;
                            // Stream raw `fillByte` octets into the trailing `ElementUnused` region.
                            for _ in 0..rem_bytes {
                                self.writer.write_bytes(&[fill])?;
                            }
                        } else if let Some(rb) = pad_raw_byte {
                            // Pad with repeated raw byte entity according to justification.
                            check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                            let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                                &s,
                                eff_encoding,
                                utf16_width == dfdl_sir::common::Utf16Width::Variable,
                            );
                            let padded_bytes = self.build_justified_bytes(
                                &encoded,
                                &[rb],
                                pad_count,
                                justification,
                                pad_head,
                                term,
                            )?;
                            self.writer.write_bytes(&padded_bytes)?;
                        } else {
                            // Pad with Unicode pad character and encode the resulting string.
                            check_unmappable_text(pad_char_str, &eff_encoding, enc_err_policy)?;
                            let mut padded = String::with_capacity(
                                s.len().saturating_add(pad_count.saturating_mul(4)),
                            );
                            append_justified_chars(
                                &mut padded,
                                &s,
                                pad_ch,
                                pad_count,
                                justification,
                                pad_head,
                            );
                            let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                                &padded,
                                eff_encoding,
                                utf16_width == dfdl_sir::common::Utf16Width::Variable,
                            );
                            self.writer.write_bytes(&encoded)?;
                        }
                    } else if char_count > target_len {
                        // DFDL §13.2.1: Only non-nil xs:string values can be truncated.
                        let can_truncate = allow_truncate
                            && matches!(val, DfdlValue::String(_))
                            && term.framing.truncate_specified_length_string;
                        if !can_truncate {
                            // Fail when truncation is disallowed (nil, non-string, or property="no").
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        // Center justification cannot unambiguously choose which end to truncate.
                        if justification == TextJustification::Center {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        // Truncate from the right end for `Left`/`None`, or from the left end for `Right`.
                        let truncated = truncate_dfdl_chars(
                            &s,
                            target_len,
                            justification == TextJustification::Right,
                            &eff_encoding,
                            utf16_width,
                        );
                        // Under `utf16Width="fixed"`, dropping a 2-unit surrogate pair may leave
                        // `trunc_units == target_len - 1` (since a lone surrogate half cannot be written);
                        // pad or fill the remaining unit so total output still hits `target_len`.
                        let trunc_units = dfdl_char_count(&truncated, &eff_encoding, utf16_width);
                        if trunc_units < target_len {
                            let rem_units = target_len.saturating_sub(trunc_units);
                            if eff_pad_kind == TextPadKind::PadChar {
                                // Fill the post-truncation deficit using raw-byte or char padding.
                                if let Some(rb) = pad_raw_byte {
                                    // Raw-byte entity padding for remaining units (valid only on 8-bit encodings).
                                    check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                                    let encoded =
                                        dfdl_core::encoding::encode_text_string_with_utf16_width(
                                            &truncated,
                                            eff_encoding,
                                            utf16_width == dfdl_sir::common::Utf16Width::Variable,
                                        );
                                    let padded_bytes = self.build_justified_bytes(
                                        &encoded,
                                        &[rb],
                                        rem_units,
                                        justification,
                                        pad_head,
                                        term,
                                    )?;
                                    self.writer.write_bytes(&padded_bytes)?;
                                } else {
                                    // Unicode pad-character padding for remaining units before encoding.
                                    check_unmappable_text(
                                        pad_char_str,
                                        &eff_encoding,
                                        enc_err_policy,
                                    )?;
                                    let mut padded = String::with_capacity(
                                        truncated.len().saturating_add(rem_units.saturating_mul(4)),
                                    );
                                    append_justified_chars(
                                        &mut padded,
                                        &truncated,
                                        pad_ch,
                                        rem_units,
                                        justification,
                                        pad_head,
                                    );
                                    let encoded =
                                        dfdl_core::encoding::encode_text_string_with_utf16_width(
                                            &padded,
                                            eff_encoding,
                                            utf16_width == dfdl_sir::common::Utf16Width::Variable,
                                        );
                                    self.writer.write_bytes(&encoded)?;
                                }
                            } else {
                                // `textPadKind="none"`: emit trailing `fillByte`s for the leftover unit(s).
                                let encoded =
                                    dfdl_core::encoding::encode_text_string_with_utf16_width(
                                        &truncated,
                                        eff_encoding,
                                        utf16_width == dfdl_sir::common::Utf16Width::Variable,
                                    );
                                let rem_bytes =
                                    rem_units.saturating_mul(fill_unit_bytes(&eff_encoding));
                                let fill = self.eff_fill_byte_value(term)? as u8;
                                self.writer.write_bytes(&encoded)?;
                                for _ in 0..rem_bytes {
                                    self.writer.write_bytes(&[fill])?;
                                }
                            }
                        } else {
                            // Truncation hit `target_len` exactly; encode and emit without extra padding.
                            let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                                &truncated,
                                eff_encoding,
                                utf16_width == dfdl_sir::common::Utf16Width::Variable,
                            );
                            self.writer.write_bytes(&encoded)?;
                        }
                    } else {
                        // Exact character count match: encode and write directly.
                        let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                            &s,
                            eff_encoding,
                            utf16_width == dfdl_sir::common::Utf16Width::Variable,
                        );
                        self.writer.write_bytes(&encoded)?;
                    }
                } else {
                    // Specified length measured in bytes or bits (`lengthUnits="bytes"` / `"bits"`).
                    let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
                        &s,
                        eff_encoding,
                        utf16_width == dfdl_sir::common::Utf16Width::Variable,
                    );
                    // `Bits` floor-divides `target_len` by 8 into whole bytes for text payload and padding;
                    // any remaining `target_len % 8` bits are emitted afterward as trailing `fillByte` bits.
                    let (target_bytes, trailing_unused_bits) = match term.framing.length_units {
                        LengthUnits::Bits => (target_len / 8, target_len % 8),
                        _ => (target_len, 0),
                    };
                    if encoded.len() < target_bytes {
                        // Under-length byte path: fill or pad to `target_bytes`.
                        let pad_len = target_bytes.saturating_sub(encoded.len());
                        if eff_pad_kind == TextPadKind::None {
                            // DFDL §13.2.1 / T2-P1-2: Fill unused byte space directly with fillByte without justification.
                            self.writer.write_bytes(&encoded)?;
                            let fill = self.eff_fill_byte_value(term)? as u8;
                            // Emit `pad_len` trailing `fillByte` octets directly.
                            for _ in 0..pad_len {
                                self.writer.write_bytes(&[fill])?;
                            }
                        } else {
                            // Pad with encoded pad-character bytes; `build_justified_bytes` places
                            // whole `pad_bytes` units per justification and any remainder in `fillByte`.
                            let pad_bytes = encode_pad_bytes_for_unparse(
                                pad_str,
                                &eff_encoding,
                                enc_err_policy,
                            )?;
                            let padded_bytes = self.build_justified_bytes(
                                &encoded,
                                &pad_bytes,
                                pad_len,
                                justification,
                                pad_head,
                                term,
                            )?;
                            self.writer.write_bytes(&padded_bytes)?;
                        }
                    } else if encoded.len() > target_bytes {
                        // DFDL §13.2.1 / T2-P1-3: Only non-nil xs:string values can be truncated, on whole char boundaries.
                        let can_truncate = allow_truncate
                            && matches!(val, DfdlValue::String(_))
                            && term.framing.truncate_specified_length_string;
                        if !can_truncate {
                            // Reject overflow when truncation is disabled or element is nil / non-string.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        if justification == TextJustification::Center {
                            // DFDL forbids truncating center-justified strings.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        // Truncate on whole character boundaries so multi-byte sequences stay valid.
                        let trunc_bytes = truncate_encoded_whole_chars(
                            &s,
                            &eff_encoding,
                            target_bytes,
                            justification == TextJustification::Right,
                        );
                        // Dropping a multi-byte character at the boundary can leave `trunc_bytes.len() < target_bytes`
                        // by `1..(char_bytes - 1)` bytes; pad or fill the remaining bytes to reach `target_bytes`.
                        if trunc_bytes.len() < target_bytes {
                            let rem = target_bytes.saturating_sub(trunc_bytes.len());
                            if eff_pad_kind == TextPadKind::PadChar {
                                // Pad the remaining byte deficit with `pad_bytes` (plus `fillByte` if `rem < pad_bytes.len()`).
                                let pad_bytes = encode_pad_bytes_for_unparse(
                                    pad_str,
                                    &eff_encoding,
                                    enc_err_policy,
                                )?;
                                let padded_bytes = self.build_justified_bytes(
                                    &trunc_bytes,
                                    &pad_bytes,
                                    rem,
                                    justification,
                                    pad_head,
                                    term,
                                )?;
                                self.writer.write_bytes(&padded_bytes)?;
                            } else {
                                // `textPadKind="none"`: emit trailing `fillByte`s for the leftover byte(s).
                                let fill = self.eff_fill_byte_value(term)? as u8;
                                self.writer.write_bytes(&trunc_bytes)?;
                                for _ in 0..rem {
                                    self.writer.write_bytes(&[fill])?;
                                }
                            }
                        } else {
                            // Truncated bytes matched `target_bytes` exactly.
                            self.writer.write_bytes(&trunc_bytes)?;
                        }
                    } else {
                        // Exact byte length match: write encoded payload directly.
                        self.writer.write_bytes(&encoded)?;
                    }
                    // Emit any remaining `target_len % 8` bits when `lengthUnits="bits"`.
                    // Note: `write_fill_padding` writes low-order fill bits in the writer's current bit order.
                    if trailing_unused_bits > 0 {
                        let fill = self.eff_fill_byte_value(term)?;
                        crate::framing::write_fill_padding(
                            self.writer,
                            fill,
                            trailing_unused_bits,
                        )?;
                    }
                }
                // Explicit/implicit specified-length handling already emitted the element; return early.
                return Ok(());
            }
        }

        // Unpadded fallback: UTF-8 and ASCII-compatible encodings can stream `s` bytes directly.
        // ASCII text in an ASCII-superset encoding (e.g. ISO-8859-1, Windows-1252) has identical bytes.
        if eff_encoding.is_utf8() || (s.is_ascii() && eff_encoding.is_ascii_superset()) {
            self.writer.write_bytes(s.as_bytes())?;
            return Ok(());
        }

        // Non-UTF-8/non-ASCII unpadded fallback: transcode `s` into target encoding bytes and write.
        let encoded = dfdl_core::encoding::encode_text_string_with_utf16_width(
            &s,
            eff_encoding,
            utf16_width == dfdl_sir::common::Utf16Width::Variable,
        );
        self.writer.write_bytes(&encoded)?;
        Ok(())
    }
}
