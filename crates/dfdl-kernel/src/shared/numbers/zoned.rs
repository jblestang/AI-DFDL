//! EBCDIC and ASCII zoned-decimal overpunch numeric parsing and unparsing.
//!
//! # Architecture Role
//!
//! This module implements the character-level zoned numeric kernel shared by both
//! the parser (`kernel::parser::text::zoned`) and the unparser
//! (`kernel::unparser::element::text` and `expr::eval::navigation`). Upstream
//! callers decode raw wire bytes into a `String` using the resolved DFDL character
//! encoding (or pass an infoset `DfdlValue` for unparsing), validate encoding
//! compatibility via `validate_zoned_encoding`, and delegate digit/sign translation
//! and virtual-decimal/scaling math to this module.
//!
//! # Zoned Sign Styles & Overpunch Mapping
//!
//! In `dfdl:textNumberRep="zoned"`, the sign of a signed decimal is carried in the
//! zone nibble of either the leading (`+000`) or trailing (`000+`) digit position:
//!
//! ```text
//! Style / Mode              | Unsigned / +0..+9           | Negative -0..-9
//! --------------------------+-----------------------------+---------------------------------
//! EBCDIC (native)           | '{', 'A'..'I' (0xC0..0xC9)  | '}', 'J'..'R' (0xD0..0xD9)
//!                           | '\', '÷', 'S'..'Z' (0xE0..) | '^', '£'..'¾' (0xB0..0xB9)
//!                           | '0'..'9' (unsigned zone 0xF)|
//! AsciiTranslatedEbcdic     | '0'..'9', '{', 'A'..'I'     | '}', 'J'..'R'
//! AsciiStandard             | '0'..'9'                    | 'p', 'q'..'y'
//! AsciiCaRealiaModified     | '0'..'9'                    | ' ', '!'..')'
//! AsciiTandemModified       | '0'..'9'                    | U+0080..U+0089
//! ```
//!
//! # Key Invariants
//!
//! - **Encoding restrictions**: Sub-byte encodings, UTF-16, and UTF-32 are
//!   rejected with a `SchemaDefinition` error; `AsciiTandemModified` additionally
//!   requires an ISO-8859-1 compatible single-byte encoding (not UTF-8, ASCII,
//!   or CP1252) because negative digits occupy `0x80..=0x89`.
//! - **Sign placement**: When `decimal_signed` is `true`, the resolved pattern
//!   must carry `+` at the leading or trailing edge; when `false`, negative
//!   overpunch signs are rejected (and any positive overpunch is rejected under
//!   `TextNumberCheckPolicy::Strict`).
//! - **Negative-zero normalization**: Both parsing and unparsing collapse signed
//!   zero values (e.g., `"-0"`, `"-0.00"`) to unsigned zero strings.
//! - **Pattern reuse**: Hot paths pass a pre-compiled `CompiledNumberPattern`
//!   so `parse_zoned_number_with_compiled` and `encode_zoned_number_with_compiled`
//!   avoid re-parsing `textNumberPattern` per element.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties Specific to Number with Text Representation)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Properties Specific to Zoned Text Numbers)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Virtual decimal `V` and scaling `P` semantics)

extern crate alloc;
use alloc::string::String;

use super::pattern::{apply_virtual_decimal_and_scaling_kind, scale_decimal_str_pow10};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Decodes an EBCDIC alternate-negative overpunch character (`0xB0..=0xB9`) to `'0'..='9'`.
///
/// In EBCDIC code page 037/1047, zone nibble `0xB` represents an alternate negative
/// overpunch alongside the primary `0xD` (`'}'`, `'J'..='R'`) zone. When decoded to
/// Unicode via Latin-1/ISO-8859-1 byte mapping, EBCDIC bytes `0xB0..=0xB9` map to
/// the punctuation/currency characters matched here.
///
/// # Arguments
///
/// - `ch`: Decoded character from the sign-carrying digit position of an EBCDIC
///   zoned field.
///
/// # Returns
///
/// `Some('0'..='9')` when `ch` corresponds to EBCDIC `0xB0..=0xB9`, or `None`
/// if `ch` is not an alternate-negative EBCDIC overpunch character.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
fn decode_ebcdic_alternate_negative_digit(ch: char) -> Option<char> {
    // Map IBM-037 bytes 0xB0..=0xB9 (Unicode Latin-1 equivalents) to digits '0'..='9'.
    match ch {
        '^' => Some('0'), // EBCDIC 0xB0 -> -0
        '£' => Some('1'), // EBCDIC 0xB1 -> -1
        '¥' => Some('2'), // EBCDIC 0xB2 -> -2
        '·' => Some('3'), // EBCDIC 0xB3 -> -3
        '©' => Some('4'), // EBCDIC 0xB4 -> -4
        '§' => Some('5'), // EBCDIC 0xB5 -> -5
        '¶' => Some('6'), // EBCDIC 0xB6 -> -6
        '¼' => Some('7'), // EBCDIC 0xB7 -> -7
        '½' => Some('8'), // EBCDIC 0xB8 -> -8
        '¾' => Some('9'), // EBCDIC 0xB9 -> -9
        _ => None,
    }
}

/// Decodes EBCDIC `0xE0..=0xE9` alternate-positive zone characters to `'0'..='9'`.
///
/// EBCDIC zone nibble `0xE` maps bytes `0xE0..=0xE9` (with `0xE1` decoded as
/// `'÷'` / `U+00F7` in IBM-037) to digits `'0'..='9'` with a positive sign.
///
/// Note (TDML parity — P1-28 preserved): `zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit`
/// explicitly requires EBCDIC `0xA0..=0xA9` (such as `'y'` / `0xA8`) to fail as an
/// invalid zoned digit, so only `0xE0..=0xE9` is accepted here.
///
/// # Arguments
///
/// - `ch`: Decoded character from the sign-carrying digit position of an EBCDIC
///   zoned field.
///
/// # Returns
///
/// `Some('0'..='9')` for `'\\'`, `'\u{00F7}'`, or `'S'..='Z'`, or `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
fn decode_ebcdic_alternate_positive_digit(ch: char) -> Option<char> {
    match ch {
        '\\' => Some('0'),       // EBCDIC 0xE0 -> +0
        '\u{00F7}' => Some('1'), // EBCDIC 0xE1 ('÷' in IBM-037) -> +1
        'S'..='Z' => {
            // EBCDIC 0xE2..=0xE9 ('S'..='Z') are contiguous in ASCII, mapping to '2'..='9'.
            let offset = (ch as u32).saturating_sub('S' as u32);
            Some(core::char::from_u32(('2' as u32).saturating_add(offset)).unwrap_or('2'))
        }
        _ => None,
    }
}

/// Decodes any valid EBCDIC zoned sign-position character into `(digit, sign)`.
///
/// Handles standard positive (`'{'`, `'A'..='I'`), standard negative (`'}'`,
/// `'J'..='R'`), unsigned (`'0'..='9'`), alternate positive (`0xE0..=0xE9`),
/// and alternate negative (`0xB0..=0xB9`) EBCDIC overpunch forms.
///
/// # Arguments
///
/// - `ch`: Decoded character at the leading or trailing overpunch index.
///
/// # Returns
///
/// `Ok((digit, sign))` where `digit` is `'0'..='9'` and `sign` is:
/// - `None` for unsigned `'0'..='9'` (`0xF0..=0xF9`),
/// - `Some(false)` for an explicit positive overpunch, or
/// - `Some(true)` for an explicit negative overpunch.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` if `ch` is not a recognized EBCDIC zoned digit
/// (including `0xA0..=0xA9` characters rejected per TDML parity).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
fn decode_ebcdic_zoned_digit(ch: char) -> DFDLResult<(char, Option<bool>)> {
    // Check alternate negative zone (0xB0..=0xB9) before standard EBCDIC zones.
    if let Some(d) = decode_ebcdic_alternate_negative_digit(ch) {
        return Ok((d, Some(true)));
    }
    // Check alternate positive zone (0xE0..=0xE9).
    if let Some(d) = decode_ebcdic_alternate_positive_digit(ch) {
        return Ok((d, Some(false)));
    }
    match ch {
        // Unsigned zone (0xF0..=0xF9): no explicit sign carried in the zone nibble.
        '0'..='9' => Ok((ch, None)),
        // Primary positive zone (0xC0..=0xC9): '{' is +0, 'A'..'I' are +1..+9.
        '{' => Ok(('0', Some(false))),
        'A'..='I' => {
            let offset = (ch as u32).saturating_sub('A' as u32);
            let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
            Ok((d, Some(false)))
        }
        // Primary negative zone (0xD0..=0xD9): '}' is -0, 'J'..'R' are -1..-9.
        '}' => Ok(('0', Some(true))),
        'J'..='R' => {
            let offset = (ch as u32).saturating_sub('J' as u32);
            let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
            Ok((d, Some(true)))
        }
        // Reject unrecognized bytes (including EBCDIC 0xA0..=0xA9 lowercase ASCII letters).
        _ => Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
        )),
    }
}

/// Decodes an overpunched (or unsigned) zoned digit character according to `style` and `is_ebcdic`.
///
/// When `is_ebcdic` is `true`, EBCDIC overpunch rules apply regardless of the
/// configured `dfdl:textZonedSignStyle` property (matching DFDL §13.6.2, where
/// `textZonedSignStyle` governs ASCII-family encodings only). Otherwise, `style`
/// selects one of the four ASCII zoned overpunch tables.
///
/// # Arguments
///
/// - `ch`: Character at the overpunch sign position (`0` for `+pattern`,
///   `char_count - 1` for `pattern+`).
/// - `style`: Configured `dfdl:textZonedSignStyle` (`TextZonedSignStyle`).
/// - `is_ebcdic`: `true` when the element encoding is EBCDIC.
///
/// # Returns
///
/// `Ok((digit, sign))` where `digit` is `'0'..='9'` and `sign` is `None` (unsigned),
/// `Some(false)` (explicit positive overpunch), or `Some(true)` (explicit negative
/// overpunch).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when `ch` does not belong to the active
/// encoding/style overpunch alphabet.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub fn decode_zoned_overpunch_digit(
    ch: char,
    style: dfdl_sir::types::TextZonedSignStyle,
    is_ebcdic: bool,
) -> DFDLResult<(char, Option<bool>)> {
    use dfdl_sir::types::TextZonedSignStyle;
    // EBCDIC encodings always use EBCDIC zone nibbles, ignoring `textZonedSignStyle`.
    if is_ebcdic {
        return decode_ebcdic_zoned_digit(ch);
    }
    match style {
        TextZonedSignStyle::AsciiStandard => match ch {
            // DFDL §13.6.2.1: ASCII standard zoned overpunch uses '0'..='9' (unsigned/+) and 'p'..='y' (-).
            '0'..='9' => Ok((ch, None)),
            'p' => Ok(('0', Some(true))),
            'q'..='y' => {
                // 'q'..='y' (0x71..=0x79) correspond to negative digits '1'..='9'.
                let offset = (ch as u32).saturating_sub('q' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
        TextZonedSignStyle::AsciiTranslatedEbcdic => match ch {
            // Translated EBCDIC preserves ASCII '{'/'A'..'I' (+) and '}'/'J'..'R' (-) from 3270/host translation.
            '0'..='9' => Ok((ch, None)),
            '{' => Ok(('0', Some(false))),
            'A'..='I' => {
                let offset = (ch as u32).saturating_sub('A' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(false)))
            }
            '}' => Ok(('0', Some(true))),
            'J'..='R' => {
                let offset = (ch as u32).saturating_sub('J' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
        TextZonedSignStyle::AsciiCaRealiaModified => match ch {
            // CA Realia modified subtracts 0x10 from '0'..'9' (0x30..0x39) to produce ' '..=')' (0x20..0x29).
            '0'..='9' => Ok((ch, None)),
            ' ' => Ok(('0', Some(true))),
            '!'..=')' => {
                let offset = (ch as u32).saturating_sub('!' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
        TextZonedSignStyle::AsciiTandemModified => match ch {
            // Tandem modified sets bit 7 on ASCII digits, placing negative 0..9 at U+0080..U+0089.
            '0'..='9' => Ok((ch, None)),
            '\u{80}' => Ok(('0', Some(true))),
            '\u{81}'..='\u{89}' => {
                let offset = (ch as u32).saturating_sub(0x81);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
    }
}

/// Validates that a `textNumberPattern` for `textNumberRep="zoned"` uses only valid zoned tokens.
///
/// Delegates to `dfdl_sir::semantic::validate_zoned_pattern`, ensuring only
/// `+`, digits `0-9`, `#`, `V`, and `P` appear in permitted zoned positions.
///
/// # Arguments
///
/// - `pat`: Raw `dfdl:textNumberPattern` string to validate.
///
/// # Returns
///
/// `Ok(())` when `pat` satisfies the DFDL zoned pattern grammar.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `pat` contains disallowed pattern
/// characters or invalid subpattern structure.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
fn validate_zoned_pattern_tokens(pat: &str) -> DFDLResult<()> {
    crate::shared::numbers::validate_zoned_pattern(pat)
}

/// Validates encoding compatibility for `dfdl:textNumberRep="zoned"`.
///
/// Enforces two DFDL §13.6.2 encoding constraints before parsing or unparsing:
/// 1. Sub-byte encodings (e.g., 7-bit/6-bit) and multi-byte UTF-16 / UTF-32
///    encodings are unsupported for zoned decimal text.
/// 2. `TextZonedSignStyle::AsciiTandemModified` encodes negative digits as
///    bytes `0x80..=0x89` (Unicode `U+0080..=U+0089`), so non-EBCDIC encodings
///    that are not ISO-8859-1 compatible (`Utf8`, `Ascii`, `Cp1252`) are
///    rejected because `0x80..=0x89` are invalid or differently mapped there.
///
/// # Arguments
///
/// - `enc`: Resolved `EncodingKind` for the schema element.
/// - `style`: Configured `TextZonedSignStyle` (`dfdl:textZonedSignStyle`).
///
/// # Returns
///
/// `Ok(())` if the encoding and sign style combination is supported.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `enc` is sub-byte, UTF-16/UTF-32,
/// or incompatible with `AsciiTandemModified`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub fn validate_zoned_encoding(
    enc: &dfdl_core::encoding::EncodingKind,
    style: dfdl_sir::types::TextZonedSignStyle,
) -> DFDLResult<()> {
    // Zoned overpunch requires a single-byte-per-character encoding (reject sub-byte, UTF-16/32, and UCS-2).
    if enc.is_sub_byte()
        || enc.is_utf16()
        || enc.is_utf32()
        || matches!(
            enc,
            dfdl_core::encoding::EncodingKind::Ucs2Be | dfdl_core::encoding::EncodingKind::Ucs2Le
        )
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: dfdl:encoding='{}' is not supported for textNumberRep='zoned'",
                enc
            ),
        ));
    }
    // Tandem modified uses 0x80..=0x89 for negative digits; reject UTF-8, 7-bit ASCII, and CP1252.
    if *enc != dfdl_core::encoding::EncodingKind::Ebcdic
        && style == dfdl_sir::types::TextZonedSignStyle::AsciiTandemModified
        && matches!(
            enc,
            dfdl_core::encoding::EncodingKind::Utf8
                | dfdl_core::encoding::EncodingKind::Ascii
                | dfdl_core::encoding::EncodingKind::Cp1252
        )
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: textZonedSignStyle='asciiTandemModified' requires ISO-8859-1 compatible encoding, found '{}'",
                enc
            ),
        ));
    }
    Ok(())
}

/// Produces a specific `SchemaDefinition` error describing why a zoned pattern failed compilation.
///
/// Checks common zoned-pattern mistakes in order—multiple `;`-separated
/// subpatterns, `#` placeholders appearing after the virtual decimal `V`, and
/// general token validation—before falling back to a generic invalid-pattern
/// message.
///
/// # Arguments
///
/// - `pat`: Raw `dfdl:textNumberPattern` string that failed `CompiledZonedPattern` lookup.
///
/// # Returns
///
/// A `DFDLError` with `DFDLErrorKind::SchemaDefinition` explaining the violation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
fn diagnose_invalid_zoned_pattern(pat: &str) -> DFDLError {
    // Zoned patterns allow only a single positive/signed subpattern; ';' negative subpatterns are invalid.
    if pat.contains(';') {
        return DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: textNumberPattern for zoned number cannot contain multiple subpatterns: '{}'",
                pat
            ),
        )
        .with_sde_kind(dfdl_core::SdeKind::InvalidZonedProperty);
    }
    // Optional '#' digits cannot follow 'V' because virtual fractional width must be fixed.
    if let Some((_, after_v)) = pat.split_once('V') {
        if after_v.trim_end_matches('+').contains('#') {
            return DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: textNumberPattern for zoned format cannot contain '#' after 'V': '{}'",
                    pat
                ),
            )
            .with_sde_kind(dfdl_core::SdeKind::InvalidZonedProperty);
        }
    }
    // Delegate remaining syntax issues to the semantic validator or emit a fallback message.
    match validate_zoned_pattern_tokens(pat) {
        Err(e) => e.with_sde_kind(dfdl_core::SdeKind::InvalidZonedProperty),
        Ok(()) => DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Invalid textNumberPattern '{}'",
                pat
            ),
        )
        .with_sde_kind(dfdl_core::SdeKind::InvalidZonedProperty),
    }
}

/// Decodes a zoned numeric text representation without a pre-compiled pattern.
///
/// Test-only convenience wrapper around `parse_zoned_number_with_compiled` that
/// passes `compiled_opt = None`, parsing `pattern_opt` on demand. Supports leading
/// overpunch (`+pattern`), trailing overpunch (`pattern+`), unsigned zoned
/// numbers, and virtual decimal / `P` scaling.
///
/// # Arguments
///
/// - `input`: Decoded character string representing the zoned field on the wire.
/// - `pattern_opt`: Optional `dfdl:textNumberPattern` (`None` defaults to `"+0"`).
/// - `style`: Configured `dfdl:textZonedSignStyle`.
/// - `is_ebcdic`: `true` when decoded from an EBCDIC encoding.
/// - `decimal_signed`: Value of `dfdl:decimalSigned` (`true` allows/expects a sign).
/// - `check_policy`: `dfdl:textNumberCheckPolicy` (`Strict` vs `Lax`).
///
/// # Returns
///
/// Canonical ASCII numeric string (optional leading `'-'`, digits, and optional
/// `'.'` inserted by `V`/`P` scaling).
///
/// # Errors
///
/// Returns `SchemaDefinition` for invalid patterns or missing `+` on signed
/// schemas, or `Parse` for empty input, invalid zoned digits, or policy/sign
/// mismatches.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn parse_zoned_number(
    input: &str,
    pattern_opt: Option<&str>,
    style: dfdl_sir::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    check_policy: dfdl_sir::types::TextNumberCheckPolicy,
) -> DFDLResult<String> {
    parse_zoned_number_with_compiled(
        input,
        None,
        pattern_opt,
        style,
        is_ebcdic,
        decimal_signed,
        check_policy,
    )
}

/// Decodes a zoned numeric text representation, reusing a schema-compiled pattern when available.
///
/// Resolves `CompiledZonedPattern` metadata (either from `compiled_opt` when its
/// `raw` string matches `pattern_opt`, by leniently parsing `pattern_opt`, or by
/// defaulting to `+0`), validates sign placement against `decimal_signed`, decodes
/// the overpunch character at index `0` (leading) or `char_count - 1` (trailing),
/// verifies every remaining character is an ASCII digit, enforces `decimalSigned`
/// and `textNumberCheckPolicy` rules, applies virtual decimal (`V`) / scaling
/// (`P`), and collapses negative zero to an unsigned string.
///
/// # Arguments
///
/// - `input`: Decoded text slice for the zoned field (must be non-empty).
/// - `compiled_opt`: Optional pre-compiled `CompiledNumberPattern` from the schema plan.
/// - `pattern_opt`: Optional raw `dfdl:textNumberPattern` (`None` uses `"+0"`).
/// - `style`: Configured `dfdl:textZonedSignStyle` for non-EBCDIC encodings.
/// - `is_ebcdic`: `true` if the wire encoding is EBCDIC.
/// - `decimal_signed`: Value of `dfdl:decimalSigned`.
/// - `check_policy`: `dfdl:textNumberCheckPolicy` governing strict sign presence.
///
/// # Returns
///
/// Canonical decimal string suitable for downstream integer/decimal parsing
/// (digits `'0'..='9'`, optional `'.'`, and optional leading `'-'` when non-zero).
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: `pattern_opt` is not a valid zoned pattern,
///   or `decimal_signed` is `true` without a leading or trailing `+` in the pattern.
/// - `DFDLErrorKind::Parse`: `input` is empty, contains a non-digit or invalid
///   overpunch character, carries a negative (or strict positive) overpunch when
///   `decimal_signed` is `false`, or lacks an explicit overpunch in EBCDIC /
///   `AsciiTranslatedEbcdic` under `Strict` when `decimal_signed` is `true`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn parse_zoned_number_with_compiled(
    input: &str,
    compiled_opt: Option<&dfdl_sir::semantic::CompiledNumberPattern>,
    pattern_opt: Option<&str>,
    style: dfdl_sir::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    check_policy: dfdl_sir::types::TextNumberCheckPolicy,
) -> DFDLResult<String> {
    use dfdl_sir::semantic::{CompiledNumberPattern, CompiledZonedPattern};

    // Resolve compiled pattern metadata, reusing `compiled_opt` only when `raw` matches.
    let owned_compiled;
    let compiled_pat: Option<&CompiledNumberPattern>;
    let zoned_meta: &CompiledZonedPattern;
    let default_zoned = CompiledZonedPattern::default_plus_zero();

    if let Some(pat) = pattern_opt {
        let pat_ref = if let Some(c) = compiled_opt.filter(|c| c.raw == pat) {
            c
        } else {
            owned_compiled = crate::shared::numbers::parse_number_pattern_lenient(pat);
            &owned_compiled
        };
        let Some(ref z) = pat_ref.zoned else {
            return Err(diagnose_invalid_zoned_pattern(pat));
        };
        compiled_pat = Some(pat_ref);
        zoned_meta = z;
    } else {
        compiled_pat = None;
        zoned_meta = &default_zoned;
    }

    let is_leading = zoned_meta.is_leading;
    let is_trailing = zoned_meta.is_trailing;
    // Signed zoned decimals require '+' at either the start or end of `textNumberPattern`.
    if decimal_signed && !(is_leading || is_trailing) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
        ));
    }

    let clean = input;
    if clean.is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Unable to parse empty string for zoned decimal",
        ));
    }

    // Determine the 0-based character index carrying the overpunched sign nibble, if any.
    let char_count = clean.chars().count();
    let overpunch_idx = if is_leading {
        Some(0usize)
    } else if is_trailing {
        Some(char_count.saturating_sub(1))
    } else {
        None
    };

    let mut digits = String::with_capacity(clean.len().saturating_add(2));
    let mut is_negative = false;
    let mut saw_overpunch_sign = false;

    for (idx, ch) in clean.chars().enumerate() {
        if Some(idx) == overpunch_idx {
            // Decode the sign-bearing digit position using the active style/EBCDIC table.
            let (d, sign) = decode_zoned_overpunch_digit(ch, style, is_ebcdic)?;
            digits.push(d);
            if let Some(neg) = sign {
                saw_overpunch_sign = true;
                if neg {
                    is_negative = true;
                }
            }
        } else {
            // All non-overpunch positions must be plain ASCII digits `'0'..='9'`.
            if !ch.is_ascii_digit() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
                ));
            }
            digits.push(ch);
        }
    }

    // Negative values are always illegal when `dfdl:decimalSigned="no"`.
    if is_negative && !decimal_signed {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: signed zoned overpunch not allowed when dfdl:decimalSigned is 'no'",
        ));
    }
    // Under Strict check policy, even an explicit positive overpunch is forbidden when unsigned.
    if saw_overpunch_sign
        && !decimal_signed
        && check_policy == dfdl_sir::types::TextNumberCheckPolicy::Strict
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: signed zoned overpunch not allowed when dfdl:decimalSigned is 'no'",
        ));
    }
    // For EBCDIC and TranslatedEBCDIC signed fields under Strict policy, unsigned '0'..'9'
    // (0xF0..=0xF9) at the sign position is rejected because an explicit C/D/E/B zone is required.
    if !saw_overpunch_sign
        && decimal_signed
        && check_policy == dfdl_sir::types::TextNumberCheckPolicy::Strict
        && (is_ebcdic || style == dfdl_sir::types::TextZonedSignStyle::AsciiTranslatedEbcdic)
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: signed zoned number requires overpunch sign when dfdl:textNumberCheckPolicy='strict'",
        ));
    }

    // Apply virtual decimal ('V') or scaling ('P') positioning when present in the pattern.
    let num_str = if let Some(c_pat) = compiled_pat.filter(|c| c.has_vp) {
        apply_virtual_decimal_and_scaling_kind(&digits, c_pat.body_kind)
    } else {
        digits
    };

    // Suppress minus sign on negative zero (e.g., "-0" or "-0.00") to normalize infoset output.
    if is_negative {
        let all_zeros = num_str.chars().all(|c| c == '0' || c == '.');
        if all_zeros {
            Ok(num_str)
        } else {
            Ok(alloc::format!("-{}", num_str))
        }
    } else {
        Ok(num_str)
    }
}

/// Encodes a single ASCII digit `'0'..='9'` into its zoned overpunch character.
///
/// Mirrors `decode_zoned_overpunch_digit` for unparsing:
/// - For `is_ebcdic` or `AsciiTranslatedEbcdic`, emits `'}'`/`'J'..='R'` for
///   negative values and `'{'`/`'A'..='I'` for non-negative values.
/// - For `AsciiStandard`, emits `'p'`/`'q'..='y'` when negative and leaves `digit`
///   unchanged when non-negative.
/// - For `AsciiCaRealiaModified`, emits `' '`/`'!'..=')'` when negative and leaves
///   `digit` unchanged when non-negative.
/// - For `AsciiTandemModified`, emits `U+0080..=U+0089` when negative and leaves
///   `digit` unchanged when non-negative.
///
/// # Arguments
///
/// - `digit`: ASCII digit character `'0'..='9'` (non-digits default to `0`).
/// - `is_negative`: `true` if the encoded number is strictly negative.
/// - `style`: Configured `dfdl:textZonedSignStyle`.
/// - `is_ebcdic`: `true` when unparsing to an EBCDIC encoding.
///
/// # Returns
///
/// The overpunched `char` ready for writing at the leading or trailing sign position.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub fn encode_zoned_overpunch_digit(
    digit: char,
    is_negative: bool,
    style: dfdl_sir::types::TextZonedSignStyle,
    is_ebcdic: bool,
) -> char {
    use dfdl_sir::types::TextZonedSignStyle;
    let d_val = digit.to_digit(10).unwrap_or(0);
    // EBCDIC and TranslatedEBCDIC always overpunch both positive ('{'/'A'..'I') and negative ('}'/'J'..'R').
    if is_ebcdic || style == TextZonedSignStyle::AsciiTranslatedEbcdic {
        if is_negative {
            if d_val == 0 {
                '}'
            } else {
                core::char::from_u32(('J' as u32).saturating_add(d_val.saturating_sub(1)))
                    .unwrap_or('J')
            }
        } else if d_val == 0 {
            '{'
        } else {
            core::char::from_u32(('A' as u32).saturating_add(d_val.saturating_sub(1)))
                .unwrap_or('A')
        }
    } else {
        // Non-EBCDIC ASCII styles leave non-negative digits as plain '0'..='9'.
        match style {
            TextZonedSignStyle::AsciiStandard | TextZonedSignStyle::AsciiTranslatedEbcdic => {
                if is_negative {
                    if d_val == 0 {
                        'p'
                    } else {
                        core::char::from_u32(('q' as u32).saturating_add(d_val.saturating_sub(1)))
                            .unwrap_or('q')
                    }
                } else {
                    digit
                }
            }
            TextZonedSignStyle::AsciiCaRealiaModified => {
                if is_negative {
                    if d_val == 0 {
                        ' '
                    } else {
                        core::char::from_u32(('!' as u32).saturating_add(d_val.saturating_sub(1)))
                            .unwrap_or('!')
                    }
                } else {
                    digit
                }
            }
            TextZonedSignStyle::AsciiTandemModified => {
                if is_negative {
                    // Add digit value 0..=9 directly to base code point 0x80.
                    core::char::from_u32(0x80u32.saturating_add(d_val)).unwrap_or('\u{80}')
                } else {
                    digit
                }
            }
        }
    }
}

/// Encodes a numeric `DfdlValue` into zoned decimal text without a pre-compiled pattern.
///
/// Test-only convenience wrapper around `encode_zoned_number_with_compiled` that
/// passes `compiled_opt = None`.
///
/// # Arguments
///
/// - `val`: Numeric `DfdlValue` from the infoset to unparse.
/// - `pattern_opt`: Optional `dfdl:textNumberPattern` (`None` defaults to `"+0"`).
/// - `style`: Configured `dfdl:textZonedSignStyle`.
/// - `is_ebcdic`: `true` when unparsing to an EBCDIC encoding.
/// - `decimal_signed`: Value of `dfdl:decimalSigned`.
/// - `rounding`: Active `NumberRounding` policy and increment configuration.
///
/// # Returns
///
/// Formatted zoned decimal string ready for character encoding onto the wire.
///
/// # Errors
///
/// Returns `SchemaDefinition` for invalid patterns or missing `+` when signed,
/// or `Unparse` if `val` is negative when `decimal_signed` is `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn encode_zoned_number(
    val: &dfdl_infoset::DfdlValue,
    pattern_opt: Option<&str>,
    style: dfdl_sir::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    rounding: crate::shared::rounding::NumberRounding<'_>,
) -> DFDLResult<String> {
    encode_zoned_number_with_compiled(
        val,
        None,
        pattern_opt,
        style,
        is_ebcdic,
        decimal_signed,
        rounding,
    )
}

/// Encodes a numeric `DfdlValue` into zoned decimal text, reusing a compiled pattern.
///
/// Formats `val` via `expand_exponent`, splits sign and integer/fractional parts,
/// enforces `decimal_signed` sign-placement and non-negative constraints, applies
/// increment rounding (explicit or pattern-derived), scales and rounds according
/// to `v_scale` (`V`), `p_left` (`PP00`), `p_right` (`00PP`), or plain integer
/// width (`req_digits`), normalizes `-0` to positive, and replaces the leading or
/// trailing character with its zoned overpunch when `decimal_signed` is `true`.
///
/// # Arguments
///
/// - `val`: Numeric infoset `DfdlValue` to serialize.
/// - `compiled_opt`: Optional pre-compiled `CompiledNumberPattern` from the schema plan.
/// - `pattern_opt`: Optional raw `dfdl:textNumberPattern` (`None` uses `"+0"`).
/// - `style`: Configured `dfdl:textZonedSignStyle` for non-EBCDIC encodings.
/// - `is_ebcdic`: `true` when target encoding is EBCDIC.
/// - `decimal_signed`: Value of `dfdl:decimalSigned`.
/// - `rounding`: Active `NumberRounding` mode and optional explicit increment.
///
/// # Returns
///
/// Fixed-width (at least `req_digits`) zoned decimal string with the leading or
/// trailing digit overpunched when `decimal_signed` is `true`.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: `pattern_opt` fails zoned token/pattern
///   validation, or `decimal_signed` is `true` without leading/trailing `+`.
/// - `DFDLErrorKind::Unparse`: `val` is negative while `decimal_signed` is `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_zoned_number_with_compiled(
    val: &dfdl_infoset::DfdlValue,
    compiled_opt: Option<&dfdl_sir::semantic::CompiledNumberPattern>,
    pattern_opt: Option<&str>,
    style: dfdl_sir::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    rounding: crate::shared::rounding::NumberRounding<'_>,
) -> DFDLResult<String> {
    use crate::shared::rounding::{round_fraction, round_to_increment};
    use dfdl_sir::semantic::CompiledZonedPattern;

    // Resolve `CompiledZonedPattern`, preferring `compiled_opt` when its raw pattern matches.
    let owned_zoned;
    let default_zoned = CompiledZonedPattern::default_plus_zero();
    let zoned_meta: &CompiledZonedPattern = if let Some(pat) = pattern_opt {
        if let Some(c) = compiled_opt.filter(|c| c.raw == pat) {
            let Some(ref z) = c.zoned else {
                return Err(diagnose_invalid_zoned_pattern(pat));
            };
            z
        } else {
            validate_zoned_pattern_tokens(pat)?;
            let Some(z) = crate::shared::numbers::compile_zoned_pattern_optional(pat) else {
                return Err(diagnose_invalid_zoned_pattern(pat));
            };
            owned_zoned = z;
            &owned_zoned
        }
    } else {
        &default_zoned
    };

    // Expand scientific notation (e.g., `1E-3` -> `0.001`) and separate sign, integer, and fraction.
    let raw_str = crate::shared::rounding::expand_exponent(&alloc::format!("{}", val));
    let trimmed = raw_str.trim();
    let (mut is_negative, unsigned_str) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (int_raw, frac_raw) = unsigned_str.split_once('.').unwrap_or((unsigned_str, ""));

    let is_leading = zoned_meta.is_leading;
    let is_trailing = zoned_meta.is_trailing;
    // Signed zoned decimals require '+' at either the start or end of `textNumberPattern`.
    if decimal_signed && !(is_leading || is_trailing) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
        ));
    }

    // Unsigned schemas (`dfdl:decimalSigned="no"`) cannot represent negative values.
    if is_negative && !decimal_signed {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: negative zoned decimal not allowed when dfdl:decimalSigned is 'no'",
        ));
    }

    let req_digits = zoned_meta.req_digits;
    let digit_slots = zoned_meta.digit_slots;
    let v_scale = zoned_meta.v_scale;
    let p_left = zoned_meta.p_left;
    let p_right = zoned_meta.p_right;

    let mut work_int = String::from(int_raw);
    let mut work_frac = String::from(frac_raw);
    // Apply explicit rounding increment when `textNumberRounding="explicit"`, else pattern increment.
    if let Some(inc) = if rounding.explicit {
        rounding.increment
    } else {
        zoned_meta.pattern_increment.as_deref()
    } {
        if let Some((i, f)) =
            round_to_increment(&work_int, &work_frac, inc, rounding.mode, is_negative)
        {
            work_int = i;
            work_frac = f;
        }
    }
    let digits = if v_scale > 0 {
        // Virtual decimal (`V`): round to `v_scale` fractional digits and concatenate as plain digits.
        round_fraction(
            &mut work_int,
            &mut work_frac,
            v_scale,
            rounding.mode,
            is_negative,
        );
        let mut scaled_digits =
            String::with_capacity(work_int.len().saturating_add(v_scale).saturating_add(2));
        scaled_digits.push_str(&work_int);
        let mut f_chars = work_frac.chars();
        for _ in 0..v_scale {
            scaled_digits.push(f_chars.next().unwrap_or('0'));
        }
        // Strip leading zeros and reset sign if rounding produced zero.
        let trimmed_int = scaled_digits.trim_start_matches('0');
        let significant = if trimmed_int.is_empty() {
            "0"
        } else {
            trimmed_int
        };
        if significant == "0" {
            is_negative = false;
        }
        // Left-pad with `'0'` to satisfy mandatory `req_digits` pattern width.
        let pad_len = req_digits.saturating_sub(significant.len());
        let mut out = String::with_capacity(req_digits.max(significant.len()));
        for _ in 0..pad_len {
            out.push('0');
        }
        out.push_str(significant);
        out
    } else if p_left > 0 {
        // Leading `P` scaling (`PP000`): value * 10^p_left is stored across `digit_slots` fractional places.
        let scaled =
            scale_decimal_str_pow10(&alloc::format!("{}.{}", work_int, work_frac), p_left as i32);
        let (mut s_int, mut s_frac) = match scaled.split_once('.') {
            Some((i, f)) => (String::from(i), String::from(f)),
            None => (scaled, String::new()),
        };
        round_fraction(
            &mut s_int,
            &mut s_frac,
            digit_slots,
            rounding.mode,
            is_negative,
        );
        // Retain all `digit_slots` fractional places for leading-`P` patterns so direct
        // kernel callers passing `+PP00#` preserve scale on parse round-trip (`AUD-H17`).
        // For normative `P+0+` patterns `req_digits == digit_slots`, so output is identical.
        let target_digits = digit_slots.max(req_digits);
        while s_frac.len() > target_digits && s_frac.ends_with('0') {
            s_frac.pop();
        }
        while s_frac.len() < target_digits {
            s_frac.push('0');
        }
        // Prepend non-zero integer overflow digits if magnitude exceeds the `PP000` range.
        let out = if s_int != "0" {
            alloc::format!("{}{}", s_int, s_frac)
        } else {
            s_frac
        };
        if out.bytes().all(|b| b == b'0') {
            is_negative = false;
        }
        out
    } else if p_right > 0 {
        // Trailing `P` scaling (`000PP`): shift decimal point left by `p_right` places (divide by 10^p_right).
        let (mut p_int, mut p_frac) = if work_int.len() >= p_right {
            let trim_len = work_int.len().saturating_sub(p_right);
            let mut pf = String::from(work_int.get(trim_len..).unwrap_or(""));
            pf.push_str(&work_frac);
            (String::from(work_int.get(..trim_len).unwrap_or("")), pf)
        } else {
            // Fewer integer digits than `p_right`: pad leading zeros into the fractional part before rounding.
            let mut pf =
                alloc::string::String::from("0").repeat(p_right.saturating_sub(work_int.len()));
            pf.push_str(&work_int);
            pf.push_str(&work_frac);
            (String::from("0"), pf)
        };
        round_fraction(&mut p_int, &mut p_frac, 0, rounding.mode, is_negative);
        let trimmed_int = p_int.trim_start_matches('0');
        let significant = if trimmed_int.is_empty() {
            "0"
        } else {
            trimmed_int
        };
        if significant == "0" {
            is_negative = false;
        }
        let pad_len = req_digits.saturating_sub(significant.len());
        let mut out = String::with_capacity(req_digits.max(significant.len()));
        for _ in 0..pad_len {
            out.push('0');
        }
        out.push_str(significant);
        out
    } else {
        // Unscaled integer zoned pattern: round any fractional part to 0 decimal places.
        round_fraction(&mut work_int, &mut work_frac, 0, rounding.mode, is_negative);
        let trimmed_int = work_int.trim_start_matches('0');
        let significant = if trimmed_int.is_empty() {
            "0"
        } else {
            trimmed_int
        };
        if significant == "0" {
            is_negative = false;
        }
        let pad_len = req_digits.saturating_sub(significant.len());
        let mut out = String::with_capacity(req_digits.max(significant.len()));
        for _ in 0..pad_len {
            out.push('0');
        }
        out.push_str(significant);
        out
    };

    // Overpunch the leading or trailing digit with the resolved sign when `decimal_signed` is true.
    let mut chars: alloc::vec::Vec<char> = digits.chars().collect();
    if decimal_signed {
        if is_leading {
            if let Some(first) = chars.first_mut() {
                *first = encode_zoned_overpunch_digit(*first, is_negative, style, is_ebcdic);
            }
        } else if is_trailing {
            if let Some(last) = chars.last_mut() {
                *last = encode_zoned_overpunch_digit(*last, is_negative, style, is_ebcdic);
            }
        }
    }
    Ok(chars.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_sir::types::TextZonedSignStyle;

    /// Verifies `AsciiCaRealiaModified` trailing space (`' '`) decodes as negative zero digit (`-0`)
    /// on a 10-digit trailing-sign pattern (`0000000000+`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    #[test]
    fn test_ascii_ca_realia_modified_trailing_space_negative_zero() {
        // Act: parse `"123456789 "` with trailing `' '` representing `-0` in CA Realia modified style.
        let parsed = parse_zoned_number(
            "123456789 ",
            Some("0000000000+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            false,
            true,
            dfdl_sir::types::TextNumberCheckPolicy::Strict,
        );
        // Assert: trailing `' '` yields digit `'0'` and promotes the whole number to negative.
        assert_eq!(parsed.ok().as_deref(), Some("-1234567890"));
    }

    /// Verifies virtual decimal (`V`) encoding for both leading and trailing `AsciiStandard`
    /// zoned patterns and confirms parse round-trip parity.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    #[test]
    fn test_encode_zoned_v_pattern_and_roundtrip() {
        // Arrange: negative decimal `-9.99` with 9 mandatory digit slots (`0000000V00`).
        let val = dfdl_infoset::DfdlValue::Decimal("-9.99".into());
        // Act 1: leading `+` overpunches the leading `'0'` into `'p'` (`-0`).
        let encoded_lead = encode_zoned_number(
            &val,
            Some("+0000000V00"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::shared::rounding::NumberRounding::default(),
        );
        // Assert 1: leading overpunch produces `"p00000999"`.
        assert_eq!(encoded_lead.ok().as_deref(), Some("p00000999"));

        // Act 2: trailing `+` overpunches the final `'9'` into `'y'` (`-9`).
        let encoded_trail = encode_zoned_number(
            &val,
            Some("0000000V00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::shared::rounding::NumberRounding::default(),
        );
        // Assert 2: trailing overpunch produces `"00000099y"`.
        assert_eq!(encoded_trail.as_deref().ok(), Some("00000099y"));

        // Act & Assert 3: re-parsing the trailing-sign output restores `"-0000009.99"`.
        if let Ok(ref txt) = encoded_trail {
            let reparsed = parse_zoned_number(
                txt,
                Some("0000000V00+"),
                TextZonedSignStyle::AsciiStandard,
                false,
                true,
                dfdl_sir::types::TextNumberCheckPolicy::Strict,
            );
            assert_eq!(reparsed.ok().as_deref(), Some("-0000009.99"));
        }
    }

    /// Verifies `validate_zoned_encoding` rejects `Ucs2Be` and `Ucs2Le` (`AUD-14`).
    #[test]
    fn test_aud14_validate_zoned_encoding_rejects_ucs2() {
        for enc in [
            dfdl_core::encoding::EncodingKind::Ucs2Be,
            dfdl_core::encoding::EncodingKind::Ucs2Le,
        ] {
            let err = validate_zoned_encoding(&enc, TextZonedSignStyle::AsciiStandard);
            assert!(
                matches!(err, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition),
                "expected SchemaDefinition for {enc:?}, got {err:?}"
            );
        }
    }

    /// Regression test for `AUD-H17`: leading-`P` patterns with optional `#` preserve full
    /// `digit_slots` precision on format/encode so `apply_virtual_decimal_and_scaling` round-trips
    /// without 10x scale loss for direct kernel callers.
    #[test]
    fn test_aud_h17_leading_p_optional_hash_roundtrip() {
        let cases = [
            ("PP000", "0.0012", "120", "0.00120"),
            ("PP00#", "0.0012", "120", "0.00120"),
            ("PP00#", "0.00123", "123", "0.00123"),
            ("PP0##", "0.001", "100", "0.00100"),
            ("PP000", "1.23", "123000", "1.23000"),
        ];
        for (pat, input, expected_wire, expected_reparsed) in cases {
            let val = dfdl_infoset::DfdlValue::Decimal(input.into());
            let wire = crate::shared::numbers::format::format_text_number(
                &val,
                Some(pat),
                ".",
                ",",
                None,
                crate::shared::rounding::NumberRounding::default(),
            );
            assert_eq!(wire, expected_wire, "format mismatch for {pat} on {input}");
            let reparsed =
                crate::shared::numbers::pattern::apply_virtual_decimal_and_scaling(&wire, pat);
            assert_eq!(
                reparsed, expected_reparsed,
                "reparse mismatch for {pat} on {input}"
            );
        }

        // Zoned `+PP00#` is rejected directly by `encode_zoned_number` (`SchemaDefinition`),
        // while valid `+PP000` encodes and round-trips `"0.0012"` cleanly.
        let z_val = dfdl_infoset::DfdlValue::Decimal("0.0012".into());
        assert!(matches!(
            encode_zoned_number(
                &z_val,
                Some("+PP00#"),
                TextZonedSignStyle::AsciiStandard,
                false,
                true,
                crate::shared::rounding::NumberRounding::default(),
            ),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));
        let z_wire = encode_zoned_number(
            &z_val,
            Some("+PP000"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::shared::rounding::NumberRounding::default(),
        )
        .ok();
        assert_eq!(z_wire.as_deref(), Some("120"));
        let z_reparsed = parse_zoned_number(
            "120",
            Some("+PP000"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            dfdl_sir::types::TextNumberCheckPolicy::Lax,
        )
        .ok();
        assert_eq!(z_reparsed.as_deref(), Some("0.00120"));
    }
}
