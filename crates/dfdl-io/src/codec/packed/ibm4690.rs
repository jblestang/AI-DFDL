//! IBM 4690 Packed Decimal encoding and decoding (`DFDL 1.0 §13.7.1`).

use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLResult};

/// Decodes IBM 4690 Packed Decimal bytes into `(is_negative, unsigned_digits_string)`
/// without `i64` overflow.
///
/// IBM 4690 packed decimals store nibbles in big-endian order with:
/// 1. Zero or more leading `0xF` filler nibbles before any sign or digit.
/// 2. At most one leading `0xD` negative sign nibble immediately before digits.
/// 3. One or more decimal digit nibbles (`0x0..=0x9`).
///
/// All-`0xF` filler streams or streams containing only `0xF`/`0xD` without any
/// digit nibble are rejected per DFDL 1.0 subsection 13.7.1.3.
///
/// # Arguments
///
/// * `bytes` - Non-empty big-endian byte slice encoded in IBM 4690 packed
///   format.
///
/// # Returns
///
/// `Ok((is_negative, digits))` where `digits` is a normalized non-empty ASCII
/// decimal string with leading zeros stripped (or `"0"` for zero).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` if `bytes` is empty, a `0xF` or `0xD` nibble
/// appears out of order (after digits or repeated), an invalid nibble
/// (`0xA`, `0xB`, `0xC`, `0xE`) is encountered, or no digit nibbles are present.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn decode_ibm4690_packed_str(bytes: &[u8]) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    // Empty input has 0 bits and cannot contain any IBM 4690 digit nibbles.
    if bytes.is_empty() {
        return Err(DFDLError::parse(dfdl_types::ParseKind::InsufficientData,
            "Parse Error: Length in bits 0 out of range (Insufficient binary data for IBM 4690 packed decimal)",
        ));
    }

    // State machine flags: `0xF* -> 0xD? -> [0..=9]+`.
    let mut is_negative = false;
    let mut saw_digits = false;
    let mut digits = String::with_capacity(bytes.len().saturating_mul(2));

    for &byte in bytes {
        // Process high nibble then low nibble in big-endian order.
        let nibbles = [(byte >> 4) & 0x0F, byte & 0x0F];
        for &nibble in &nibbles {
            if nibble == 0x0F {
                // Leading 0xF before digits/sign is IBM 4690 filler padding.
                if saw_digits || is_negative {
                    return Err(DFDLError::parse(
                        dfdl_types::ParseKind::InvalidPackedNibble,
                        "Unexpected 0xF pad nibble after digits in IBM 4690 packed decimal",
                    ));
                }
            } else if nibble == 0x0D {
                // Leading 0xD denotes negative and may appear at most once before digits.
                if saw_digits || is_negative {
                    return Err(DFDLError::parse(
                        dfdl_types::ParseKind::InvalidPackedNibble,
                        "Unexpected 0xD sign nibble in IBM 4690 packed decimal",
                    ));
                }
                is_negative = true;
            } else if nibble <= 9 {
                // Decimal digit nibble: locks out subsequent 0xF or 0xD nibbles.
                saw_digits = true;
                digits.push(core::char::from_digit(u32::from(nibble), 10).unwrap_or('0'));
            } else {
                // Nibbles 0xA, 0xB, 0xC, and 0xE are illegal in IBM 4690 packed format.
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidPackedNibble,
                    "Invalid nibble in IBM 4690 packed decimal",
                ));
            }
        }
    }

    // DFDL §13.7.1.3 / T2-P0-5: All-0xF filler without any digit nibble is invalid.
    if !saw_digits {
        return Err(DFDLError::parse(
            dfdl_types::ParseKind::InvalidPackedNibble,
            "Parse Error: No digits found in IBM 4690 packed decimal",
        ));
    }

    // Strip leading zeros while preserving "0" if all parsed digits were zero.
    let trimmed = digits.trim_start_matches('0');
    let norm = if trimmed.is_empty() {
        String::from("0")
    } else {
        String::from(trimmed)
    };
    Ok((is_negative, norm))
}

/// Decodes a signed `i64` integer from IBM 4690 Packed Decimal format.
///
/// Uses `decode_ibm4690_packed_str` to extract sign and digits, then converts
/// the magnitude into `i64` with explicit support for `i64::MIN`.
///
/// # Arguments
///
/// * `bytes` - Non-empty big-endian byte slice in IBM 4690 packed format.
///
/// # Returns
///
/// The decoded signed `i64` value (`i64::MIN..=i64::MAX`).
///
/// # Errors
///
/// * Returns `DFDLErrorKind::Parse` on malformed IBM 4690 nibble sequences or
///   empty input.
/// * Returns `DFDLErrorKind::ArithmeticOverflow` (via `arithmetic_overflow`) if
///   the decoded value falls outside `i64::MIN..=i64::MAX`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn decode_ibm4690_packed(bytes: &[u8]) -> DFDLResult<i64> {
    let (is_neg, digits) = decode_ibm4690_packed_str(bytes)?;
    super::parse_signed_digits_to_i64(is_neg, &digits, "IBM 4690 packed decimal overflow")
}


/// Encodes decimal digits and sign into IBM 4690 Packed Decimal bytes.
///
/// Normalizes leading zeros (encoding zero without a negative sign nibble),
/// prepends `'D'` when `is_neg` is `true` and the magnitude is non-zero,
/// prepends a leading `'F'` filler nibble if the resulting nibble count is odd
/// to align to whole bytes, and packs nibble pairs big-endian.
///
/// # Arguments
///
/// * `digits` - Unsigned ASCII decimal digit string.
/// * `is_neg` - Sign flag (`true` for negative; ignored when normalized
///   magnitude is `"0"`).
///
/// # Returns
///
/// Minimal byte-aligned `Vec<u8>` in IBM 4690 packed decimal representation.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_ibm4690_packed_digits(digits: &str, is_neg: bool) -> Vec<u8> {
    use alloc::string::String;
    // Strip leading zeros; collapse empty/all-zero to canonical "0".
    let stripped = digits.trim_start_matches('0');
    let digits_str = if stripped.is_empty() { "0" } else { stripped };
    let is_zero = digits_str == "0";

    // Build nibble sequence: optional 'D' sign (negative non-zero only) followed by digits.
    let mut nibble_str = String::with_capacity(digits_str.len().saturating_add(2));
    if is_neg && !is_zero {
        nibble_str.push('D');
    }
    nibble_str.push_str(digits_str);
    // Byte-align odd nibble lengths by prepending IBM 4690 filler nibble 'F'.
    if !nibble_str.len().is_multiple_of(2) {
        nibble_str.insert(0, 'F');
    }

    let mut bytes = Vec::with_capacity(nibble_str.len() / 2);
    let chars: Vec<char> = nibble_str.chars().collect();
    let mut i = 0usize;
    // Pack adjacent hex-character nibbles into big-endian bytes.
    while i < chars.len() {
        let n1 = chars.get(i).and_then(|c| c.to_digit(16)).unwrap_or(0) as u8;
        let n2 = chars
            .get(i.saturating_add(1))
            .and_then(|c| c.to_digit(16))
            .unwrap_or(0) as u8;
        bytes.push((n1 << 4) | n2);
        i = i.saturating_add(2);
    }
    bytes
}

/// Encodes a signed `i64` integer into IBM 4690 Packed Decimal format.
///
/// Formats `value.unsigned_abs()` so `i64::MIN` encodes accurately without
/// overflow and delegates to `encode_ibm4690_packed_digits`.
///
/// # Arguments
///
/// * `value` - Signed 64-bit integer to serialize.
///
/// # Returns
///
/// Minimal byte-aligned `Vec<u8>` in IBM 4690 packed decimal representation.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_ibm4690_packed(value: i64) -> Vec<u8> {
    let is_neg = value < 0;
    // Use unsigned_abs() so i64::MIN (-2^63) formats without signed negation overflow.
    let digits_str = alloc::format!("{}", value.unsigned_abs());
    encode_ibm4690_packed_digits(&digits_str, is_neg)
}

