//! Text encoding helpers: unmappable detection, justification, padding, and truncation.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm};
use dfdl_sir::types::{TextJustification, Utf16Width};

/// Checks `text` for characters that cannot be represented in `eff_encoding` when
/// `dfdl:encodingErrorPolicy="error"`.
///
/// # Arguments
///
/// - `text`: UTF-8 string to validate before encoding.
/// - `eff_encoding`: Target character encoding (`EncodingKind`).
/// - `policy_error`: `true` when `encodingErrorPolicy="error"`, `false` when `"replace"`.
///
/// # Returns
///
/// `Ok(())` if `policy_error` is `false` or all characters in `text` are representable.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` (`UnmappableCharacterException`) naming the first
/// unmappable Unicode scalar value and codepoint when `policy_error` is `true`.
///
/// # Edge Cases
///
/// - **`policy_error == false` (`"replace"`)**: Returns `Ok(())` without scanning `text`,
///   allowing downstream `encode_text_string` to emit the encoding's replacement character.
/// - **Empty `text`**: Always succeeds in `O(1)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
pub(crate) fn check_unmappable_text(
    text: &str,
    eff_encoding: &dfdl_core::encoding::EncodingKind,
    policy_error: bool,
) -> DFDLResult<()> {
    // Only scan when `encodingErrorPolicy="error"`; under `"replace"`, `encode_text_string`
    // substitutes the encoding's replacement character automatically.
    if policy_error {
        if let Some(ch) = dfdl_core::encoding::find_unmappable_char(text, eff_encoding) {
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::EncodingError,
                &alloc::format!(
                    "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                    ch,
                    ch as u32,
                    eff_encoding
                ),
            ));
        }
    }
    Ok(())
}

/// Resolves the effective DFDL pad character (or `%#rXX;` raw byte entity string) for a given
/// infoset value type.
///
/// Uses type-specific pad properties (`textNumberPadCharacter`, `textBooleanPadCharacter`,
/// `textCalendarPadCharacter`) when defined, falling back to `textStringPadCharacter`
/// (`text_pad_char`, default `" "`).
///
/// # Arguments
///
/// - `schema`: Owning `SemanticSchema` used to retrieve `TextFormatPlan` and `CalendarPlan`.
/// - `term`: Schema term whose pad properties are queried.
/// - `val`: Infoset value determining which DFDL type-family pad property applies.
///
/// # Returns
///
/// Borrowed string slice containing either a single pad character or a raw byte entity.
///
/// # Edge Cases
///
/// - **Unset `TextFormatPlan` or unset type-specific pad**: Falls back to `textStringPadCharacter`
///   (`text_pad_char`) and finally `" "` when no `TextFormatPlan` is attached.
/// - **Raw byte pad entities (`%#rXX;`)**: Returned verbatim as borrowed slices so callers can
///   detect them via `parse_raw_byte_entity` before attempting UTF-8 char extraction.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`textPadKind` and pad character properties)
pub(crate) fn pad_char_for_value<'a>(
    schema: &'a SemanticSchema,
    term: &'a SemanticTerm,
    val: &DfdlValue,
) -> &'a str {
    let tf = term.text_format(schema);
    // `text_pad_char` holds `dfdl:textStringPadCharacter` (or the default single ASCII space `" "`).
    let default_pad = tf.map_or(" ", |t| t.text_pad_char.as_str());
    match val {
        // Numeric types consult `textNumberPadCharacter` first.
        DfdlValue::Int(_)
        | DfdlValue::Long(_)
        | DfdlValue::Short(_)
        | DfdlValue::Byte(_)
        | DfdlValue::UnsignedInt(_)
        | DfdlValue::UnsignedLong(_)
        | DfdlValue::UnsignedShort(_)
        | DfdlValue::UnsignedByte(_)
        | DfdlValue::Float(_)
        | DfdlValue::Double(_)
        | DfdlValue::Decimal(_) => tf
            .and_then(|t| t.text_number_pad_character.as_deref())
            .unwrap_or(default_pad),
        // Boolean types consult `textBooleanPadCharacter` first.
        DfdlValue::Boolean(_) => tf
            .and_then(|t| t.text_boolean_pad_character.as_deref())
            .unwrap_or(default_pad),
        // Calendar types consult `textCalendarPadCharacter` on `CalendarPlan` first.
        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => term
            .calendar_plan(schema)
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .unwrap_or(default_pad),
        // Strings, hexBinary, and remaining types use `default_pad` directly.
        _ => default_pad,
    }
}

/// Computes the DFDL character count of `s` under `enc` and `utf16_width`.
///
/// For `UTF-16BE` / `UTF-16LE` with `dfdl:utf16Width="fixed"`, each 16-bit code unit (including
/// each half of a surrogate pair) counts as one DFDL character. Otherwise counts Unicode scalar
/// values (`s.chars().count()`).
///
/// # Arguments
///
/// - `s`: Input UTF-8 string slice.
/// - `enc`: Effective encoding kind.
/// - `utf16_width`: Schema `dfdl:utf16Width` setting (`Fixed` vs `Variable`).
///
/// # Returns
///
/// Character length of `s` in DFDL `lengthUnits="characters"` units.
///
/// # Edge Cases
///
/// - **UTF-16 surrogate pairs**: Under `utf16Width="fixed"`, supplementary-plane characters
///   (`U+10000..=U+10FFFF`) count as `2` UTF-16 code units; under `utf16Width="variable"` or
///   other encodings, they count as `1` Unicode scalar value.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`utf16Width`)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthUnits="characters"`)
pub(super) fn dfdl_char_count(
    s: &str,
    enc: &dfdl_core::encoding::EncodingKind,
    utf16_width: Utf16Width,
) -> usize {
    // Only UTF-16 under `utf16Width="fixed"` counts 16-bit code units (surrogate pairs = 2).
    if enc.is_fixed_utf16(utf16_width == Utf16Width::Fixed) {
        s.encode_utf16().count()
    } else {
        // All other encodings (including UTF-16 with `utf16Width="variable"`) count Unicode scalars.
        s.chars().count()
    }
}

/// Returns the fixed byte width per character unit used when emitting `ElementUnused`
/// `fillByte` padding under `lengthUnits="characters"` and `textPadKind="none"`.
///
/// # Arguments
///
/// - `enc`: Effective fixed-width character encoding (`UTF-16` -> `2`, `UTF-32` -> `4`, else `1`).
///
/// # Returns
///
/// Number of bytes per character code unit (`1`, `2`, or `4`).
///
/// # Edge Cases
///
/// - Assumes caller already rejected variable-width encodings (UTF-8, `utf16Width="variable"`)
///   when `textPadKind="none"` and `lengthUnits="characters"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`ElementUnused` region)
pub(super) const fn fill_unit_bytes(enc: &dfdl_core::encoding::EncodingKind) -> usize {
    match enc.code_unit_bytes() {
        Some(n) => n,
        None => 1,
    }
}

/// Appends `s` and `pad_count` copies of `pad_ch` into `out` according to DFDL text
/// justification (`Right`, `Center`, or `Left`/`None` governed by `pad_head`).
///
/// For `Center` justification with an odd `pad_count`, the extra pad character is placed on
/// the left (`pad_left = ceil(pad_count / 2)`, `pad_right = floor(pad_count / 2)`).
///
/// # Arguments
///
/// - `out`: Destination string buffer appended to in place.
/// - `s`: Content string to pad.
/// - `pad_ch`: Pad character to repeat.
/// - `pad_count`: Total number of pad characters to insert.
/// - `justification`: Effective `TextJustification` for the element's simple type.
/// - `pad_head`: When `true` and `justification` is neither `Right` nor `Center`, inserts
///   padding at the head (`textTrimKind="head"`) instead of the tail.
///
/// # Edge Cases
///
/// - **Zero `pad_count`**: Emits `s` into `out` unmodified without inserting pad characters.
/// - **Head trimming (`textTrimKind="head"`)**: When `justification` is `Left` or `None` and
///   `pad_head` is `true`, padding is placed before `s` (matching head-trimming parsers).
/// - **Odd `Center` padding**: Places the extra pad character on the left (`ceil(pad_count / 2)`
///   left, `floor(pad_count / 2)` right).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text justification and padding)
pub(super) fn append_justified_chars(
    out: &mut String,
    s: &str,
    pad_ch: char,
    pad_count: usize,
    justification: dfdl_sir::types::TextJustification,
    pad_head: bool,
) {
    match justification {
        // Right-justified: prepend `pad_count` pad chars, then content.
        dfdl_sir::types::TextJustification::Right => {
            out.extend(core::iter::repeat_n(pad_ch, pad_count));
            out.push_str(s);
        }
        // Center-justified: split pad chars with odd extra pad placed on the left.
        dfdl_sir::types::TextJustification::Center => {
            let pad_left = pad_count.div_ceil(2);
            let pad_right = pad_count.checked_div(2).unwrap_or(0);
            out.extend(core::iter::repeat_n(pad_ch, pad_left));
            out.push_str(s);
            out.extend(core::iter::repeat_n(pad_ch, pad_right));
        }
        // Left/None-justified: prepend when `textTrimKind="head"`, otherwise append.
        _ => {
            if pad_head {
                out.extend(core::iter::repeat_n(pad_ch, pad_count));
                out.push_str(s);
            } else {
                out.push_str(s);
                out.extend(core::iter::repeat_n(pad_ch, pad_count));
            }
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Builds a byte buffer containing `encoded` padded by whole `pad_bytes` characters up to
    /// `pad_len` bytes, placing any sub-character remainder in `ElementUnusedRegion` at the end.
    ///
    /// When `pad_bytes` is multi-byte (e.g. UTF-16 or UTF-8 multi-byte pad character) and
    /// `pad_len` is not an exact multiple of `pad_bytes.len()`, `pad_len / unit` whole pad
    /// characters are justified around `encoded`, and the remaining `pad_len % unit` bytes are
    /// appended as `fillByte` at the trailing end of the element.
    ///
    /// # Byte Layout
    ///
    /// - `Right`: `[pad_bytes * total_pad_chars] [encoded] [fillByte * unused_rem]`
    /// - `Center`: `[pad_bytes * ceil(N/2)] [encoded] [pad_bytes * floor(N/2)] [fillByte * unused_rem]`
    /// - `Left`/`None` (`pad_head = false`): `[encoded] [pad_bytes * total_pad_chars] [fillByte * unused_rem]`
    /// - `Left`/`None` (`pad_head = true`): `[pad_bytes * total_pad_chars] [encoded] [fillByte * unused_rem]`
    ///
    /// # Arguments
    ///
    /// - `encoded`: Already-encoded payload bytes.
    /// - `pad_bytes`: Encoded byte sequence of a single pad character (or 1-byte raw entity).
    /// - `pad_len`: Total padding byte budget (`target_bytes - encoded.len()`).
    /// - `justification`: Effective `TextJustification` controlling pad placement.
    /// - `pad_head`: When `true` and `justification` is not `Right`/`Center`, places pad
    ///   characters before `encoded`.
    /// - `term`: Semantic schema term used to resolve `eff_fill_byte_value` for `unused_rem`.
    ///
    /// # Returns
    ///
    /// Newly allocated `Vec<u8>` of exact length `encoded.len() + pad_len`.
    ///
    /// # Errors
    ///
    /// Propagates errors from `self.eff_fill_byte_value(term)` when `unused_rem > 0`.
    ///
    /// # Edge Cases
    ///
    /// - **Empty `pad_bytes` (`unit == 0`)**: Degenerates safely to emitting `encoded` followed by
    ///   `pad_len` copies of `fillByte`.
    /// - **Zero `pad_len`**: Returns an exact copy of `encoded` without invoking `eff_fill_byte_value`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Justified padding and `ElementUnused` region)
    pub(crate) fn build_justified_bytes(
        &self,
        encoded: &[u8],
        pad_bytes: &[u8],
        pad_len: usize,
        justification: TextJustification,
        pad_head: bool,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        let mut out = Vec::with_capacity(encoded.len().saturating_add(pad_len));
        let unit = pad_bytes.len();
        // Split `pad_len` into whole pad-character multiples plus trailing sub-character `fillByte`s.
        // Guard against `unit == 0` so empty `pad_bytes` degenerates safely to pure `fillByte` output.
        let total_pad_chars = if unit > 0 {
            pad_len.checked_div(unit).unwrap_or(0)
        } else {
            0
        };
        let unused_rem = if unit > 0 {
            pad_len.checked_rem(unit).unwrap_or(pad_len)
        } else {
            pad_len
        };
        // Helper closure to repeat `pad_bytes` `char_count` times with a single-byte fast path.
        let push_pad_chars = |buf: &mut Vec<u8>, char_count: usize| {
            // Skip work when zero pad chars are needed or `pad_bytes` is empty.
            if char_count == 0 || unit == 0 {
                return;
            }
            if unit == 1 {
                // Single-byte pad fast path avoids slice copying overhead in a loop.
                if let Some(&b) = pad_bytes.first() {
                    buf.extend(core::iter::repeat_n(b, char_count));
                }
            } else {
                // Multi-byte pad characters repeat the entire encoded unit slice `char_count` times.
                for _ in 0..char_count {
                    buf.extend_from_slice(pad_bytes);
                }
            }
        };
        match justification {
            // Right justification places all whole pad characters before `encoded`.
            TextJustification::Right => {
                push_pad_chars(&mut out, total_pad_chars);
                out.extend_from_slice(encoded);
            }
            // Center justification places `ceil(N / 2)` pad chars on the left and `floor(N / 2)` on the right.
            TextJustification::Center => {
                let left_chars = total_pad_chars.div_ceil(2);
                let right_chars = total_pad_chars.checked_div(2).unwrap_or(0);
                push_pad_chars(&mut out, left_chars);
                out.extend_from_slice(encoded);
                push_pad_chars(&mut out, right_chars);
            }
            // Left/None justification prepends pad chars when `textTrimKind="head"`, else appends them.
            _ => {
                if pad_head {
                    push_pad_chars(&mut out, total_pad_chars);
                    out.extend_from_slice(encoded);
                } else {
                    out.extend_from_slice(encoded);
                    push_pad_chars(&mut out, total_pad_chars);
                }
            }
        }
        // Emit any sub-character byte remainder at the end as `ElementUnused` `fillByte`.
        if unused_rem > 0 {
            let fill = self.eff_fill_byte_value(term)? as u8;
            out.extend(core::iter::repeat_n(fill, unused_rem));
        }
        Ok(out)
    }
}

/// Truncates `s` to at most `target_len` DFDL character units without splitting UTF-16 surrogate pairs.
///
/// When `from_right` is `false` (left/none justification), keeps the longest prefix fitting
/// within `target_len`; when `from_right` is `true` (`Right` justification), keeps the longest
/// suffix fitting within `target_len`. Under `utf16Width="fixed"` on `UTF-16`, supplementary-plane
/// characters (`len_utf16() == 2`) count as 2 units and are never half-emitted.
///
/// # Arguments
///
/// - `s`: Input UTF-8 string.
/// - `target_len`: Maximum allowed DFDL character units.
/// - `from_right`: `true` to keep trailing characters, `false` to keep leading characters.
/// - `enc`: Effective encoding kind.
/// - `utf16_width`: `Utf16Width::Fixed` vs `Utf16Width::Variable`.
///
/// # Returns
///
/// Truncated `String` whose `dfdl_char_count` is `<= target_len`.
///
/// # Edge Cases
///
/// - **Zero `target_len`**: Returns an empty `String`.
/// - **Boundary surrogate pair under `utf16Width="fixed"`**: If 1 unit remains and the next
///   character requires 2 UTF-16 code units (`len_utf16() == 2`), stops cleanly before that
///   character so no lone surrogate half is ever emitted; caller re-pads the 1-unit deficit.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
pub(super) fn truncate_dfdl_chars(
    s: &str,
    target_len: usize,
    from_right: bool,
    enc: &dfdl_core::encoding::EncodingKind,
    utf16_width: Utf16Width,
) -> String {
    // Only `UTF-16BE` / `UTF-16LE` with `utf16Width="fixed"` weigh supplementary scalars as 2 units.
    let fixed_utf16 = enc.is_fixed_utf16(utf16_width == Utf16Width::Fixed);
    let unit_len = |ch: char| -> usize {
        if fixed_utf16 {
            ch.len_utf16()
        } else {
            1
        }
    };
    if !from_right {
        // Keep leading characters up to `target_len` units.
        let mut out = String::new();
        let mut used = 0usize;
        for ch in s.chars() {
            let w = unit_len(ch);
            // Stop before adding a character whose code-unit width would exceed `target_len`.
            if used.saturating_add(w) > target_len {
                break;
            }
            out.push(ch);
            used = used.saturating_add(w);
        }
        out
    } else {
        // Collect trailing characters in reverse up to `target_len` units, then reverse back into
        // original logical forward order.
        let mut rev: Vec<char> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let w = unit_len(ch);
            // Stop before adding a character from the right whose width would overflow `target_len`.
            if used.saturating_add(w) > target_len {
                break;
            }
            rev.push(ch);
            used = used.saturating_add(w);
        }
        rev.into_iter().rev().collect()
    }
}

/// Encodes and truncates `s` to at most `target_bytes` bytes without splitting multi-byte
/// characters in `enc`.
///
/// Each scalar character in `s` is encoded independently via a 4-byte stack buffer (`char_buf`)
/// and accumulated whole-character-at-a-time until the next character would exceed
/// `target_bytes`.
///
/// # Arguments
///
/// - `s`: Input UTF-8 string.
/// - `enc`: Target character encoding (`EncodingKind`).
/// - `target_bytes`: Maximum byte budget.
/// - `from_right`: `true` to retain trailing whole characters (`Right` justification),
///   `false` to retain leading whole characters.
///
/// # Returns
///
/// Encoded `Vec<u8>` of length `<= target_bytes` ending (or starting) on a whole character
/// boundary.
///
/// # Edge Cases
///
/// - **Multi-byte characters at the boundary**: Never emits partial code units of a character;
///   any byte gap left below `target_bytes` is filled by the caller using `padChar` or `fillByte`.
/// - **Zero `target_bytes`**: Returns an empty `Vec<u8>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
pub(super) fn truncate_encoded_whole_chars(
    s: &str,
    enc: &dfdl_core::encoding::EncodingKind,
    target_bytes: usize,
    from_right: bool,
) -> DFDLResult<Vec<u8>> {
    // Reusable stack buffer for formatting each scalar `char` as UTF-8 prior to transcoding.
    // Avoids intermediate heap `String` allocations during per-character width measurement.
    let mut char_buf = [0u8; 4];
    if !from_right {
        // Encode and accumulate whole characters from the start until `target_bytes` would be exceeded.
        let mut out = Vec::with_capacity(target_bytes);
        for ch in s.chars() {
            let enc_ch =
                dfdl_core::encoding::try_encode_text_string(ch.encode_utf8(&mut char_buf), enc)?;
            // Stop cleanly before adding a character that would overflow `target_bytes`.
            if out.len().saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            out.extend_from_slice(&enc_ch);
        }
        Ok(out)
    } else {
        // Encode whole characters from the end, stopping before exceeding `target_bytes`, then restore order.
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let enc_ch =
                dfdl_core::encoding::try_encode_text_string(ch.encode_utf8(&mut char_buf), enc)?;
            // Stop cleanly before adding a character from the right that would overflow `target_bytes`.
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            chunks.push(enc_ch);
        }
        // Pre-allocate exact `used` byte capacity and flatten chunks in forward character order.
        let mut out = Vec::with_capacity(used);
        for chunk in chunks.into_iter().rev() {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

/// Converts an arbitrary-precision base-10 non-negative integer digit string into lowercase
/// base `radix` (e.g. `2`, `8`, or `16`).
///
/// Performs repeated base-10 long division by `radix.max(2)`, collecting remainders from
/// least-significant to most-significant digit and reversing at the end. Used for `xs:decimal`
/// or large numeric strings that exceed `i128` range under non-decimal `textStandardBase`.
///
/// # Arguments
///
/// - `digits`: String of base-10 ASCII digits (non-digit characters are ignored).
/// - `radix`: Target radix (`>= 2`, typically `2`, `8`, or `16`).
///
/// # Returns
///
/// Lowercase digit string in base `radix`, or `"0"` if `digits` is empty or all zeros.
///
/// # Edge Cases
///
/// - **Empty or all-zero `digits`**: Immediately returns `"0"` without entering the division loop.
/// - **Sub-2 `radix`**: Clamped via `radix.max(2)` to guarantee loop termination.
/// - **Non-digit bytes**: Filtered out upfront before base-10 long division.
///
/// # Complexity
///
/// Runs in `O(D^2 / log(radix))` time and `O(D)` space where `D` is `digits.len()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`)
pub use dfdl_core::codec::decimal::convert_big_dec_to_radix;

/// Formats `Infinity` / `-Infinity` including prefix, suffix, and padding affixes resolved
/// from `textNumberPattern`.
///
/// Falls back to `"-{rep}"` or `"{rep}"` when no compiled or raw `textNumberPattern` is
/// available.
///
/// # Arguments
///
/// - `rep`: Base infinity token from `textStandardInfinityRep` (default `"Inf"`).
/// - `is_negative`: `true` for negative infinity (`-INF`), `false` for positive infinity.
/// - `pattern_opt`: Optional raw `dfdl:textNumberPattern` string.
/// - `compiled_opt`: Optional precompiled `CompiledNumberPattern`.
///
/// # Returns
///
/// Formatted infinity representation with pattern affixes applied.
///
/// # Edge Cases
///
/// - **Empty `pattern_opt` (`Some("")`)**: Filtered out so empty patterns fall back cleanly to
///   `"-{rep}"` / `"{rep}"` instead of triggering pattern parsing.
/// - **Precompiled pattern**: Reuses `compiled_opt` from `TextFormatPlan` when available,
///   avoiding repeated pattern compilation on hot unparse loops.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textStandardInfinityRep` and `textNumberPattern`)
pub(super) fn format_infinity_with_pattern_affixes(
    rep: &str,
    is_negative: bool,
    pattern_opt: Option<&str>,
    compiled_opt: Option<&dfdl_sir::semantic::CompiledNumberPattern>,
) -> String {
    // Resolve a compiled pattern from either the precompiled SIR cache or raw pattern string.
    let Some(c_pat) = dfdl_kernel::shared::numbers::resolve_compiled_pattern(
        pattern_opt.filter(|p| !p.is_empty()),
        compiled_opt,
    ) else {
        // Without a pattern, negative infinity receives a bare `'-'` prefix and positive infinity is `rep`.
        return if is_negative {
            alloc::format!("-{}", rep)
        } else {
            alloc::string::ToString::to_string(rep)
        };
    };
    // Apply the compiled pattern's positive/negative prefix, suffix, and pattern padding around `rep`.
    dfdl_kernel::shared::numbers::apply_pattern_affixes_and_pad_compiled(rep, is_negative, &c_pat)
}

/// Truncates `s` on whole character boundaries so its encoded byte length in `enc` does not
/// exceed `target_bytes`, returning a UTF-8 `String` rather than raw encoded bytes.
///
/// Used by `truncate_specified_string_before_encode` when `lengthUnits` is `bytes`/`bits`
/// without an escape scheme so the returned `String` can still pass through subsequent
/// unmappable-character validation and padded byte encoding.
///
/// # Arguments
///
/// - `s`: Input UTF-8 string.
/// - `enc`: Target character encoding (`EncodingKind`).
/// - `target_bytes`: Maximum encoded byte budget.
/// - `from_right`: `true` to keep trailing characters, `false` to keep leading characters.
///
/// # Returns
///
/// Truncated UTF-8 `String` whose encoded byte length in `enc` is `<= target_bytes`.
///
/// # Edge Cases
///
/// - **Multi-byte boundary shortfall**: Unlike `truncate_encoded_whole_chars`, returns UTF-8
///   text so callers can still run `check_unmappable_text`; downstream `write_padded_text_with_trunc`
///   pads any remaining byte gap up to `target_bytes`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
pub(super) fn truncate_str_to_encoded_bytes(
    s: &str,
    enc: &dfdl_core::encoding::EncodingKind,
    target_bytes: usize,
    from_right: bool,
) -> DFDLResult<String> {
    // Reusable 4-byte UTF-8 stack buffer for per-scalar encoding width measurement.
    let mut char_buf = [0u8; 4];
    if !from_right {
        // Measure each character's encoded byte width and stop before exceeding `target_bytes`.
        let mut out = String::new();
        let mut used = 0usize;
        for ch in s.chars() {
            // Transcode a single scalar at a time to measure its exact byte footprint in `enc`.
            let enc_ch =
                dfdl_core::encoding::try_encode_text_string(ch.encode_utf8(&mut char_buf), enc)?;
            // Break before a multi-byte character that would cross `target_bytes`.
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            out.push(ch);
        }
        Ok(out)
    } else {
        // Collect whole characters from the right while total encoded bytes remain `<= target_bytes`.
        let mut kept: Vec<char> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            // Transcode from the right to avoid cutting a multi-byte character in half.
            let enc_ch =
                dfdl_core::encoding::try_encode_text_string(ch.encode_utf8(&mut char_buf), enc)?;
            // Break before a multi-byte character from the right that would cross `target_bytes`.
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            kept.push(ch);
        }
        // Reverse collected suffix characters back into logical forward order.
        Ok(kept.into_iter().rev().collect())
    }
}

/// Encodes a resolved pad character property (or exact `%#rXX;` raw byte entity) for
/// byte-oriented unparsing.
///
/// # Arguments
///
/// - `pad_str`: Raw pad property string (single character, decoded entity, or `%#rXX;` literal).
/// - `eff_enc`: Target character encoding (`EncodingKind`).
/// - `encoding_error_policy_error`: `true` to error on unmappable pad characters; `false` to
///   substitute the encoding's replacement character.
///
/// # Returns
///
/// Byte slice representing one pad unit (`[rb]` for raw byte entities, or encoded pad character).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a raw byte entity is used with a multi-byte
/// encoding (`> 8`-bit code unit), or `DFDLErrorKind::Unparse` if the pad character is unmappable
/// under `encodingErrorPolicy="error"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL raw byte entities)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text pad characters)
pub(crate) fn encode_pad_bytes_for_unparse(
    pad_str: &str,
    eff_enc: &dfdl_core::encoding::EncodingKind,
    encoding_error_policy_error: bool,
) -> DFDLResult<Vec<u8>> {
    // Raw byte entities bypass character encoding, provided the encoding's code unit is <= 8 bits.
    if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(pad_str) {
        dfdl_kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
        return Ok(alloc::vec![rb]);
    }
    // Extract the first scalar from `pad_str` (DFDL pad character properties specify one char;
    // empty values default to ASCII space), validate encodability against `encodingErrorPolicy`,
    // and encode into target bytes.
    let pad_ch = pad_str.chars().next().unwrap_or(' ');
    let mut pad_char_buf = [0u8; 4];
    let pad_char_str = pad_ch.encode_utf8(&mut pad_char_buf);
    check_unmappable_text(pad_char_str, eff_enc, encoding_error_policy_error)?;
    dfdl_core::encoding::try_encode_text_string(pad_char_str, eff_enc)
}

/// Looks up a pre-encoded static pad character for `val` when `encoding` is static (`Lot S3`).
fn lookup_compiled_pad<'s>(
    schema: &'s SemanticSchema,
    term: &SemanticTerm,
    val: &DfdlValue,
) -> Option<&'s dfdl_sir::semantic::CompiledPadEncoding> {
    if term
        .framing
        .dynamic_props
        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding)
    {
        return None;
    }
    let tf = term.text_format(schema);
    let extras = tf.and_then(|t| t.static_extras.as_deref());
    let default_pad = extras.and_then(|e| e.encoded_string_pad.as_ref());
    match val {
        DfdlValue::Int(_)
        | DfdlValue::Long(_)
        | DfdlValue::Short(_)
        | DfdlValue::Byte(_)
        | DfdlValue::UnsignedInt(_)
        | DfdlValue::UnsignedLong(_)
        | DfdlValue::UnsignedShort(_)
        | DfdlValue::UnsignedByte(_)
        | DfdlValue::Float(_)
        | DfdlValue::Double(_)
        | DfdlValue::Decimal(_) => extras
            .and_then(|e| e.encoded_number_pad.as_ref())
            .or(default_pad),
        DfdlValue::Boolean(_) => extras
            .and_then(|e| e.encoded_boolean_pad.as_ref())
            .or(default_pad),
        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => term
            .calendar_plan(schema)
            .and_then(|c| c.compiled_calendar_pad.as_deref())
            .or(default_pad),
        _ => default_pad,
    }
}

/// Resolves byte-aligned pad bytes using pre-encoded SIR metadata when available (`Lot S3`).
pub(super) fn resolve_pad_bytes_for_term<'a>(
    engine: &UnparserEngine<'a>,
    term: &SemanticTerm,
    val: &DfdlValue,
    pad_str: &str,
    eff_enc: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<alloc::borrow::Cow<'a, [u8]>> {
    if !engine.core.fused_telemetry.force_general_exec {
        if let Some(pre) = lookup_compiled_pad(engine.core.schema, term, val) {
            match pre {
                dfdl_sir::semantic::CompiledPadEncoding::Bytes(b) => {
                    return Ok(alloc::borrow::Cow::Borrowed(b.as_ref()));
                }
                dfdl_sir::semantic::CompiledPadEncoding::DeferredError(e) => {
                    return Err(e.to_dfdl_error());
                }
                dfdl_sir::semantic::CompiledPadEncoding::SubByte(_) => {}
            }
        }
        // Match default-elided `encoded_string_pad == None` for ASCII space on UTF-8/ASCII-superset.
        if pad_str == " "
            && dfdl_core::encoding::encoding_char_bits(*eff_enc).is_none()
            && (eff_enc.is_utf8() || eff_enc.is_ascii_superset())
        {
            return Ok(alloc::borrow::Cow::Borrowed(b" "));
        }
    }
    encode_pad_bytes_for_unparse(pad_str, eff_enc, term.framing.encoding_error_policy_error)
        .map(alloc::borrow::Cow::Owned)
}

/// Resolves a sub-byte pad code word using pre-encoded SIR metadata when available (`Lot S3`).
pub(super) fn resolve_sub_byte_pad_code_for_term(
    engine: &UnparserEngine<'_>,
    term: &SemanticTerm,
    val: &DfdlValue,
    pad_str: &str,
    eff_enc: &dfdl_core::encoding::EncodingKind,
    cb: usize,
) -> DFDLResult<u64> {
    if !engine.core.fused_telemetry.force_general_exec {
        if let Some(pre) = lookup_compiled_pad(engine.core.schema, term, val) {
            match pre {
                dfdl_sir::semantic::CompiledPadEncoding::SubByte(c) => return Ok(*c),
                dfdl_sir::semantic::CompiledPadEncoding::DeferredError(e) => {
                    return Err(e.to_dfdl_error());
                }
                dfdl_sir::semantic::CompiledPadEncoding::Bytes(_) => {}
            }
        }
    }
    sub_byte_pad_code(
        pad_str,
        eff_enc,
        cb,
        term.framing.encoding_error_policy_error,
    )
}

/// Resolves the `cb`-bit integer code word for a pad character or `%#rXX;` raw byte entity
/// in a sub-byte encoding.
///
/// # Arguments
///
/// - `pad_str`: Raw pad property string (single character or `%#rXX;` raw byte entity).
/// - `eff_enc`: Target sub-byte encoding (`EncodingKind`).
/// - `cb`: Character bit width (`1..=7`) used to mask raw byte entities (`rb & ((1 << cb) - 1)`).
/// - `encoding_error_policy_error`: `true` to raise `UnmappableCharacterException` on an
///   unmappable pad character; `false` to fall back to `sub_byte_replacement_code`.
///
/// # Returns
///
/// `cb`-bit code word stored in the low bits of `u64`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` (`UnmappableCharacterException`) if `pad_ch` has no mapping
/// in `eff_enc` and `encoding_error_policy_error` is `true`.
///
/// # Edge Cases
///
/// - **Empty `pad_str`**: Defaults to ASCII space `' '` before sub-byte code lookup.
/// - **`encoding_error_policy_error == false` (`"replace"`)**: Falls back to
///   `sub_byte_replacement_code` when `pad_ch` has no entry in `eff_enc`.
/// - **Raw byte entity (`%#rXX;`)**: Truncated to the low `cb` bits rather than encoded as text.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text pad characters)
pub(super) fn sub_byte_pad_code(
    pad_str: &str,
    eff_enc: &dfdl_core::encoding::EncodingKind,
    cb: usize,
    encoding_error_policy_error: bool,
) -> DFDLResult<u64> {
    // Mask `%#rXX;` raw byte pad entities to the low `cb` bits of the character width
    // so the entity value fits inside a single `cb`-bit sub-byte code slot.
    if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(pad_str) {
        return Ok(u64::from(rb) & (1u64 << cb).saturating_sub(1));
    }
    // Default to ASCII space when `pad_str` is empty, mirroring byte-oriented pad resolution.
    let pad_ch = pad_str.chars().next().unwrap_or(' ');
    // Look up `pad_ch` in the sub-byte encoding table, honoring `encodingErrorPolicy` on miss.
    match dfdl_core::encoding::strict_sub_byte_code(pad_ch, eff_enc) {
        Some(c) => Ok(c),
        // Under `encodingErrorPolicy="error"`, unmappable pad characters abort unparsing.
        None if encoding_error_policy_error => Err(DFDLError::unparse(dfdl_core::UnparseKind::EncodingError,
            &alloc::format!(
                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                pad_ch,
                pad_ch as u32,
                eff_enc
            ),
        )),
        // Under `encodingErrorPolicy="replace"`, substitute the encoding's sub-byte replacement code.
        None => Ok(dfdl_core::encoding::sub_byte_replacement_code(eff_enc)),
    }
}
