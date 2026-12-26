//! Sub-byte character-width text unparsing and specified-length string truncation.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{SemanticTerm, TextFormatPlan};
use dfdl_sir::types::{LengthKind, LengthUnits, TextJustification, TextPadKind, TextTrimKind};

use super::encoding_helpers::*;

impl<'a> UnparserEngine<'a> {
    /// Writes `s` in a sub-byte packed encoding whose characters are `cb` bits wide
    /// (e.g. 5-bit packed, 6-bit, or 7-bit character encodings).
    ///
    /// Each Unicode character in `s` is mapped to a `cb`-bit code word, padded or truncated
    /// to satisfy specified-length or minimum-length framing rules, and emitted sequentially
    /// via `self.writer.write_bits(code, cb)` in the encoding's required bit order. Any trailing
    /// sub-character or unpadded remainder bits are filled with `fillByte`, and the writer's
    /// prior bit order is restored if the write ends on a byte boundary.
    ///
    /// # Bit-Level Framing Rules
    ///
    /// - Under `lengthKind="explicit"` or `implicit` (`xs:string`), `target` character slots are
    ///   computed from `lengthUnits`: `len` for `Characters`, `len / cb` (plus `len % cb`
    ///   trailing fill bits) for `Bits`, and `(len * 8) / cb` (plus `(len * 8) % cb` trailing
    ///   fill bits) for `Bytes`.
    /// - Under `textPadKind="none"` and `lengthUnits="characters"`, missing slots are padded with
    ///   `fillByte & ((1 << cb) - 1)` directly as `cb`-bit groups; under `Bits`/`Bytes`, missing
    ///   slots are appended to `sub_byte_trailing_unused_bits` as raw `fillByte` bits.
    /// - If the writer's bit order is switched for the encoding, `prev_bit_order` is restored
    ///   only when `writer.position().0` is byte-aligned (`% 8 == 0`).
    ///
    /// # Edge Cases
    ///
    /// - **Raw-byte pad entities (`%#rXX;`)**: Masked to `cb` bits via `rb & ((1 << cb) - 1)`
    ///   without consulting character encoding tables.
    /// - **Unmappable characters**: Under `encodingErrorPolicy="error"`, any unmappable payload
    ///   or pad character fails immediately with `UnmappableCharacterException`; under `"replace"`,
    ///   `sub_byte_replacement_code` is emitted instead.
    /// - **Variable-length min-length**: `Delimited`, `Prefixed`, `Pattern`, and `EndOfParent`
    ///   elements with `textPadKind="padChar"` still pad up to `textOutputMinLength` (or
    ///   `xs:minLength`/`xs:length` for strings and `hexBinary`).
    ///
    /// # Arguments
    ///
    /// - `s`: Text payload (post-escape and post-pre-encode truncation if applicable).
    /// - `val`: Original infoset value, used to select pad character, justification, and
    ///   `xs:string` truncation / `xs:minLength` vs `textOutputMinLength` rules.
    /// - `term`: Semantic schema term supplying framing, encoding, and facet properties.
    /// - `cb`: Character width in bits (typically `1..=7` from `eff_encoding_char_bits`).
    /// - `allow_truncate`: Whether `truncateSpecifiedLengthString="yes"` is permitted; `false`
    ///   when unparsing nil representations.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all `cb`-bit character codes and trailing `fillByte` bits are written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `lengthKind="implicit"` on `xs:string` lacks
    /// `xs:length` or `xs:maxLength`.
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - A character in `s` or the pad character has no code in `eff_encoding` while
    ///   `encodingErrorPolicy="error"` (`UnmappableCharacterException`).
    /// - Code count exceeds explicit/implicit target capacity and truncation is disallowed or
    ///   `Center` justification is active.
    /// - Bit-writer or bit-order alignment fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit order and `fillByte`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthUnits`)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text padding, justification, and truncation)
    pub(crate) fn unparse_sub_byte_text(
        &mut self,
        s: &str,
        val: &DfdlValue,
        term: &SemanticTerm,
        cb: usize,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        // Resolve bit/character/byte framing properties for this sub-byte element.
        let eff_encoding = self.eff_encoding(term);
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let enc_err_policy = term.framing.encoding_error_policy_error;
        // Transcode every character in `s` to its `cb`-bit code word, enforcing `encodingErrorPolicy`.
        let mut codes: Vec<u64> = Vec::new();
        for ch in s.chars() {
            // `strict_sub_byte_code` returns `None` if `ch` has no entry in the sub-byte codepage.
            let code = match dfdl_core::encoding::strict_sub_byte_code(ch, eff_encoding) {
                Some(c) => c,
                // Under `encodingErrorPolicy="error"`, fail immediately with the offending Unicode scalar.
                None if enc_err_policy => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                            ch,
                            ch as u32,
                            eff_encoding
                        ),
                    ));
                }
                // Under `encodingErrorPolicy="replace"`, substitute the encoding's replacement code word.
                None => dfdl_core::encoding::sub_byte_replacement_code(eff_encoding),
            };
            codes.push(code);
        }
        // Track leftover sub-character bits (`length % cb`) or unpadded fill slots to emit at the end.
        let mut sub_byte_trailing_unused_bits = 0usize;
        if eff_len_kind == LengthKind::Explicit
            || (eff_len_kind == LengthKind::Implicit && matches!(val, DfdlValue::String(_)))
        {
            // Resolve target length in schema-declared units (`characters`, `bits`, or `bytes`).
            let resolved_len = if eff_len_kind == LengthKind::Explicit {
                // Explicit sub-byte length may be static or expression-driven.
                self.resolve_explicit_length(term)?
            } else {
                // Implicit `xs:string` length requires `xs:length` or `xs:maxLength`.
                Some(term.implicit_string_length().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
                    )
                })?)
            };
            // `Characters` specifies `cb`-bit character slots directly, so no sub-character remainder
            // bits exist unless `textPadKind="none"` fills missing slots differently below.
            if let Some(len) = resolved_len {
                // Convert target length into `cb`-bit character slots; any remainder bits become unused fill.
                let target = match term.framing.length_units {
                    // `Characters` directly specifies the count of `cb`-bit slots; no remainder bits.
                    LengthUnits::Characters => len,
                    // `Bits` floor-divides `len` by `cb` and queues `len % cb` trailing `fillByte` bits.
                    LengthUnits::Bits => {
                        sub_byte_trailing_unused_bits = len.checked_rem(cb).unwrap_or(0);
                        len.checked_div(cb).unwrap_or(0)
                    }
                    // `Bytes` scales `len * 8` bits first, then divides by `cb` and queues remainder bits.
                    LengthUnits::Bytes => {
                        let total_bits = len.saturating_mul(8);
                        sub_byte_trailing_unused_bits = total_bits.checked_rem(cb).unwrap_or(0);
                        total_bits.checked_div(cb).unwrap_or(0)
                    }
                };
                let justification =
                    TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
                if codes.len() > target {
                    // Truncate excess `cb`-bit codes only for non-nil `xs:string` when permitted.
                    let can_truncate = allow_truncate
                        && matches!(val, DfdlValue::String(_))
                        && term.framing.truncate_specified_length_string;
                    if !can_truncate {
                        // Overflow cannot be truncated when nil, non-string, or truncation is disabled.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    // Center justification cannot unambiguously choose which side to discard.
                    if justification == TextJustification::Center {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    // Right-justified strings keep the trailing `target` characters (`drain(..skip)`);
                    // left/none-justified strings keep the leading `target` characters (`truncate(target)`).
                    if justification == TextJustification::Right {
                        let skip = codes.len().saturating_sub(target);
                        codes.drain(..skip);
                    } else {
                        codes.truncate(target);
                    }
                } else if codes.len() < target {
                    // Under-length sub-byte path: fill with `fillByte` slots/bits or pad with `pad_code`.
                    let pad_count = target.saturating_sub(codes.len());
                    if eff_pad_kind == TextPadKind::None {
                        if term.framing.length_units == LengthUnits::Characters {
                            // Sub-byte `lengthUnits="characters"` with `textPadKind="none"` fills unused
                            // character slots with the low `cb` bits of `fillByte` (DFDL §12.1).
                            let fill = self.eff_fill_byte_value(term)?;
                            let mask = (1u64 << cb).saturating_sub(1);
                            codes.extend(core::iter::repeat_n(fill & mask, pad_count));
                        } else {
                            // Under `bits`/`bytes` with `textPadKind="none"`, defer unused slots to trailing `fillByte` bits.
                            sub_byte_trailing_unused_bits = sub_byte_trailing_unused_bits
                                .saturating_add(pad_count.saturating_mul(cb));
                        }
                    } else {
                        // Pad with `pad_code` according to `justification` and `textTrimKind`.
                        let pad_str = pad_char_for_value(self.schema, term, val);
                        let pad_decoded =
                            TextFormatPlan::decoded_pad_char_for_value(tf_opt, cal_opt, val);
                        let pad_code = sub_byte_pad_code(
                            pad_str,
                            pad_decoded,
                            &eff_encoding,
                            cb,
                            enc_err_policy,
                        )?;
                        match justification {
                            // Right justification prepends all pad codes before the content.
                            TextJustification::Right => {
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                            }
                            // Center justification splits pad codes with any odd extra pad on the left.
                            TextJustification::Center => {
                                let pad_left = pad_count.div_ceil(2);
                                let pad_right = pad_count.checked_div(2).unwrap_or(0);
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_left));
                                codes.extend(core::iter::repeat_n(pad_code, pad_right));
                            }
                            // Left/None justification pads at the head only when `textTrimKind="head"`.
                            _ => {
                                if term.framing.text_trim_kind == TextTrimKind::Head {
                                    codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                                } else {
                                    codes.extend(core::iter::repeat_n(pad_code, pad_count));
                                }
                            }
                        }
                    }
                }
            }
        } else if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) && eff_pad_kind == TextPadKind::PadChar
        {
            // Variable-length sub-byte elements still honor `textOutputMinLength` / `xs:minLength` when `padChar` is active.
            let min_unparse_len = match val {
                DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                    .eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .unwrap_or(0),
                _ => term.framing.text_output_min_length,
            };
            if min_unparse_len > 0 {
                // DFDL §13.2.1: `textOutputMinLength` is in characters for Delimited/Pattern/EndOfParent
                // (except `hexBinary`); `Prefixed` honors `lengthUnits`.
                let text_output_min_len_in_chars = !matches!(val, DfdlValue::HexBinary(_))
                    && matches!(
                        eff_len_kind,
                        LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                    );
                // Convert `min_unparse_len` into `cb`-bit character slots.
                let target = if text_output_min_len_in_chars {
                    min_unparse_len
                } else {
                    match term.framing.length_units {
                        // `Characters` specifies `cb`-bit slots directly.
                        LengthUnits::Characters => min_unparse_len,
                        // `Bits` floor-divides the bit minimum by `cb`.
                        LengthUnits::Bits => min_unparse_len.checked_div(cb).unwrap_or(0),
                        // `Bytes` converts byte minimum to bits (`* 8`) and floor-divides by `cb`.
                        LengthUnits::Bytes => (min_unparse_len.saturating_mul(8))
                            .checked_div(cb)
                            .unwrap_or(0),
                    }
                };
                if codes.len() < target {
                    // Pad short variable-length sub-byte output up to `target` `cb`-bit slots.
                    let pad_count = target.saturating_sub(codes.len());
                    let pad_str = pad_char_for_value(self.schema, term, val);
                    let pad_decoded =
                        TextFormatPlan::decoded_pad_char_for_value(tf_opt, cal_opt, val);
                    let pad_code =
                        sub_byte_pad_code(pad_str, pad_decoded, &eff_encoding, cb, enc_err_policy)?;
                    let justification =
                        TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
                    match justification {
                        // Right justification prepends pad codes to the start of `codes`.
                        TextJustification::Right => {
                            codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                        }
                        // Center justification splits pad codes around `codes` (`ceil` left, `floor` right).
                        TextJustification::Center => {
                            let pad_left = pad_count.div_ceil(2);
                            let pad_right = pad_count.checked_div(2).unwrap_or(0);
                            codes.splice(0..0, core::iter::repeat_n(pad_code, pad_left));
                            codes.extend(core::iter::repeat_n(pad_code, pad_right));
                        }
                        // Left/None justification pads at the head if `textTrimKind="head"`, else at the tail.
                        _ => {
                            if term.framing.text_trim_kind == TextTrimKind::Head {
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                            } else {
                                codes.extend(core::iter::repeat_n(pad_code, pad_count));
                            }
                        }
                    }
                }
            }
        }
        // Switch writer bit order if the sub-byte encoding mandates a specific bit order (e.g. LSB-first),
        // saving `prev_bit_order` so it can be restored if writing finishes on a byte boundary.
        let req_bo = dfdl_core::encoding::encoding_required_bit_order(eff_encoding);
        let prev_bit_order = self.writer.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            self.ensure_bit_order(bo)?;
        }
        // Emit character code words and any trailing unused fill bits inside a closure so bit-order
        // restoration runs even if writing returns an error.
        let write_res = (|| -> DFDLResult<()> {
            // Write each `cb`-bit character group sequentially.
            for code in codes {
                self.writer.write_bits(code, cb)?;
            }
            // Write any sub-character or unpadded remainder bits as `fillByte`.
            if sub_byte_trailing_unused_bits > 0 {
                let fill = self.eff_fill_byte_value(term)?;
                crate::framing::write_fill_padding(
                    self.writer,
                    fill,
                    sub_byte_trailing_unused_bits,
                )?;
            }
            Ok(())
        })();
        // Restore prior bit order only when aligned to an 8-bit byte boundary (`position().0 % 8 == 0`);
        // unaligned writes stay in the sub-byte encoding's bit order so subsequent sub-byte siblings
        // within the same byte continue packing without mid-byte bit-order reversals.
        if switched_bo && self.writer.position().0.is_multiple_of(8) {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Performs pre-encode and pre-escape truncation for `xs:string` elements when
    /// `dfdl:truncateSpecifiedLengthString="yes"` (`DFDL 1.0 §13.2.1`).
    ///
    /// When an escape scheme is active, truncating *after* escaping could sever an escape
    /// character or block-end delimiter. Instead, this helper binary-searches the longest raw
    /// character prefix (or suffix for `Right` justification) whose *escaped* representation fits
    /// within the resolved length budget. Without an escape scheme, it truncates raw characters
    /// or whole-character byte prefixes/suffixes directly.
    ///
    /// # Binary Search Invariants
    ///
    /// - `boundaries` stores byte indices of every `char` boundary in `s` plus `s.len()`, so
    ///   `slice_k(k)` is always valid UTF-8 for `k in 0..=n_chars`.
    /// - An upper-biased midpoint (`lo + (hi - lo).div_ceil(2)`) prevents infinite loops when
    ///   `hi == lo + 1`.
    /// - When `from_right` is combined with `EscapeBlock` (`GenerateEscapeBlock::WhenNeeded`),
    ///   adding a character on the left can change whether block delimiters are emitted, making
    ///   escaped length slightly non-monotonic; a 4-character lookahead (`lo + 1..=lo + 4`)
    ///   recovers any longer valid suffix.
    ///
    /// # Edge Cases
    ///
    /// - **Unresolved explicit length**: If `resolve_explicit_length(term)` returns `Ok(None)`,
    ///   truncation is skipped (`Ok(None)`) so downstream framing can proceed.
    /// - **Empty escaped string over budget**: Even `""` can expand to non-empty block
    ///   delimiters under `EscapeBlock`; if `measure(esc0) > budget`, truncation is impossible and
    ///   an `Unparse` error is returned.
    /// - **Non-string or truncation-disabled values**: Returns `Ok(None)` immediately without
    ///   modifying `s`.
    ///
    /// # Arguments
    ///
    /// - `s`: Unescaped raw string value.
    /// - `val`: Original infoset value (must be `DfdlValue::String` for truncation to apply).
    /// - `term`: Semantic schema term providing length kind, length units, justification, and
    ///   optional escape scheme.
    /// - `eff_encoding`: Resolved effective character encoding.
    /// - `sub_byte_cb`: `Some(cb)` for sub-byte encodings of `cb` bits/char, or `None` for
    ///   byte-oriented / multi-byte encodings.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(text))` if truncation (or escaped-full-string resolution when an escape scheme
    ///   is present and fits within budget) produced the final pre-encode string to emit.
    /// - `Ok(None)` if pre-encode truncation does not apply (non-string value, truncation
    ///   disabled, non-specified length kind, unresolved explicit length, or unescaped string
    ///   already within budget).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `lengthKind="implicit"` lacks `xs:length` or
    /// `xs:maxLength`.
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - `textStringJustification="center"` is combined with truncation on an over-long string.
    /// - Even the escaped empty string exceeds the resolved length budget.
    /// - Escape-scheme expansion fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (`escapeScheme`)
    pub(super) fn truncate_specified_string_before_encode(
        &mut self,
        s: &str,
        val: &DfdlValue,
        term: &SemanticTerm,
        eff_encoding: &dfdl_core::encoding::EncodingKind,
        sub_byte_cb: Option<usize>,
    ) -> DFDLResult<Option<String>> {
        let eff_len_kind = self.eff_length_kind(term);
        // Only non-escaped/escaped `xs:string` with specified length and truncation enabled qualify.
        if !matches!(val, DfdlValue::String(_))
            || !term.framing.truncate_specified_length_string
            || !matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Implicit)
        {
            return Ok(None);
        }
        // Resolve the raw length value from explicit length expression/literal or XSD string facet.
        let target_len = if eff_len_kind == LengthKind::Explicit {
            match self.resolve_explicit_length(term)? {
                Some(l) => l,
                None => return Ok(None),
            }
        } else {
            term.implicit_string_length().ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Implicit length not defined for unparse string",
                )
            })?
        };
        let justification = TextFormatPlan::text_justification_for_value(
            term.text_format(self.schema),
            term.calendar_plan(self.schema),
            val,
        );
        let is_center = justification == TextJustification::Center;
        let from_right = justification == TextJustification::Right;
        let utf16_width = term.framing.utf16_width;
        // Convert `target_len` into a scalar/character/byte budget matching `measure`:
        // - sub-byte encodings: whole `cb`-bit character slots (`floor(bits / cb)`)
        // - byte/multi-byte `Characters`: DFDL characters (`utf16Width`-aware)
        // - byte/multi-byte `Bits`/`Bytes`: whole payload bytes (`floor(bits / 8)`)
        let budget = if let Some(cb) = sub_byte_cb {
            match term.framing.length_units {
                // Character-denominated sub-byte lengths already count character slots.
                LengthUnits::Characters => target_len,
                // Bit-denominated lengths floor-divide by `cb`; partial trailing bits cannot hold a char.
                LengthUnits::Bits => target_len.checked_div(cb).unwrap_or(0),
                // Byte-denominated lengths convert to total bits first (`target_len * 8 / cb`).
                LengthUnits::Bytes => target_len.saturating_mul(8).checked_div(cb).unwrap_or(0),
            }
        } else if term.framing.length_units == LengthUnits::Characters {
            target_len
        } else {
            // Byte/bit byte-oriented lengths floor-divide `Bits` by 8 to get whole payload bytes.
            match term.framing.length_units {
                LengthUnits::Bits => target_len / 8,
                _ => target_len,
            }
        };
        // Measurement closure in the same units as `budget`.
        let measure = |text: &str| -> usize {
            if sub_byte_cb.is_some() {
                // Each Unicode scalar maps to one `cb`-bit slot in sub-byte encodings.
                text.chars().count()
            } else if term.framing.length_units == LengthUnits::Characters {
                // Count UTF-16 code units under `utf16Width="fixed"`, else Unicode scalar values.
                dfdl_char_count(text, eff_encoding, utf16_width)
            } else {
                // Measure exact encoded byte length in `eff_encoding`.
                dfdl_core::encoding::encode_text_string(text, eff_encoding).len()
            }
        };

        // Escape-scheme truncation branch: search raw character boundaries while measuring
        // the escaped byte/character width so escape sequences are never split.
        if let Some(scheme) = term.escape_scheme(self.schema) {
            // Escape the full string first; if it fits, return it directly to avoid re-escaping.
            // Pass `use_active_delims = false` because specified-length elements have no active delimiters.
            let escaped_full =
                self.apply_escape_scheme_with_delims(s, scheme, false, Some(eff_encoding))?;
            let cur = measure(&escaped_full);
            if cur <= budget {
                // Fast exit when the complete escaped string already fits within `budget`.
                return Ok(Some(escaped_full));
            }
            if is_center {
                // Center justification forbids truncation of over-long strings.
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                        cur,
                        budget
                    ),
                ));
            }
            // Verify even an empty string (which may still emit mandatory escape-block delimiters)
            // fits within `budget` before binary searching raw character counts.
            let esc0 =
                self.apply_escape_scheme_with_delims("", scheme, false, Some(eff_encoding))?;
            if measure(&esc0) > budget {
                // Even 0 payload characters overflow `budget` once delimiters/escapes are added.
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                        cur,
                        budget
                    ),
                ));
            }
            // Collect UTF-8 byte offsets of each Unicode scalar boundary (`boundaries.len() == n_chars + 1`),
            // guaranteeing `slice_k(k)` always slices cleanly on UTF-8 character boundaries.
            let mut boundaries: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
            boundaries.push(s.len());
            let n_chars = boundaries.len().saturating_sub(1);
            // Slice `k` raw characters from the left (prefix) or right (suffix for `Right` justification).
            let slice_k = |k: usize| -> &str {
                if !from_right {
                    // Prefix of `k` Unicode scalars: bytes `[0 .. boundaries[k]]`.
                    s.get(..boundaries.get(k).copied().unwrap_or(0))
                        .unwrap_or("")
                } else {
                    // Suffix of `k` Unicode scalars: bytes `[boundaries[n_chars - k] ..]`.
                    s.get(
                        boundaries
                            .get(n_chars.saturating_sub(k))
                            .copied()
                            .unwrap_or(s.len())..,
                    )
                    .unwrap_or("")
                }
            };
            // Binary search the maximum raw character count `k` in `[0..=min(n_chars, budget)]`
            // whose escaped form measures `<= budget`. Upper bound is `min(n_chars, budget)` because
            // escaping never shrinks output below `k` units/bytes for >=1-unit chars, and `lo = 0`
            // is already known valid via `esc0`.
            let mut lo = 0usize;
            let mut hi = n_chars.min(budget);
            let mut best_escaped = esc0;
            while lo < hi {
                // Upper-biased midpoint ensures convergence when `hi == lo + 1`.
                let mid = lo.saturating_add(hi.saturating_sub(lo).div_ceil(2));
                let esc_mid = self.apply_escape_scheme_with_delims(
                    slice_k(mid),
                    scheme,
                    false,
                    Some(eff_encoding),
                )?;
                if measure(&esc_mid) <= budget {
                    // `mid` fits within `budget`: record `esc_mid` and search `[mid ..= hi]`.
                    lo = mid;
                    best_escaped = esc_mid;
                } else {
                    // `mid` overflows `budget`: discard `[mid ..= hi]`.
                    hi = mid.saturating_sub(1);
                }
            }
            // Under `from_right` + `EscapeBlock` + `WhenNeeded`, escaping length is non-monotonic
            // as left-side characters are added; scan downward from `n_chars.min(budget)` to `0`
            // and pick the exact longest suffix that fits within `budget` (`AUD-F20`).
            if from_right
                && scheme.escape_kind == dfdl_sir::types::EscapeKind::EscapeBlock
                && scheme.generate_escape_block == dfdl_sir::types::GenerateEscapeBlock::WhenNeeded
            {
                let cap = n_chars.min(budget);
                let mut found: Option<String> = None;
                for k in (0..=cap).rev() {
                    let esc_k = self.apply_escape_scheme_with_delims(
                        slice_k(k),
                        scheme,
                        false,
                        Some(eff_encoding),
                    )?;
                    if measure(&esc_k) <= budget {
                        found = Some(esc_k);
                        break;
                    }
                }
                if let Some(exact) = found {
                    best_escaped = exact;
                }
            }
            return Ok(Some(best_escaped));
        }

        // Unescaped path: return `None` when `s` already fits within `budget`.
        let cur = measure(s);
        if cur <= budget {
            return Ok(None);
        }
        // Center-justified strings cannot be truncated even without an escape scheme.
        if is_center {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                    cur,
                    budget
                ),
            ));
        }
        // Truncate in the unit matching `measure`: scalar chars (sub-byte), DFDL chars, or encoded bytes.
        let truncated = if sub_byte_cb.is_some() {
            if !from_right {
                // Keep leading `budget` scalar characters for left/none-justified sub-byte text.
                s.chars().take(budget).collect()
            } else {
                // Skip leading excess characters to retain the trailing `budget` characters.
                let skip = cur.saturating_sub(budget);
                s.chars().skip(skip).collect()
            }
        } else if term.framing.length_units == LengthUnits::Characters {
            // Character-unit truncation respects `utf16Width="fixed"` surrogate-pair boundaries.
            truncate_dfdl_chars(s, budget, from_right, eff_encoding, utf16_width)
        } else {
            // Byte/bit-unit truncation trims whole characters so encoded byte length stays `<= budget`.
            truncate_str_to_encoded_bytes(s, eff_encoding, budget, from_right)
        };
        Ok(Some(truncated))
    }
}
