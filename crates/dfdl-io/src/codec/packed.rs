//! Packed decimal, BCD, and IBM 4690 packed codecs for DFDL binary numbers.
//!
//! # Architecture Role
//!
//! This module lives in `crates/dfdl-core/src/codec` and provides stateless
//! byte-level parsers (`decode_*`) and serializers (`encode_*`) for the three
//! nibble-oriented binary number representations defined by DFDL 1.0:
//!
//! - **IBM Comp-3 Packed Decimal** (`dfdl:binaryNumberRep = "packed"`): two
//!   BCD decimal digits (`0..=9`) per byte in big-endian nibble order, with a
//!   trailing 4-bit sign nibble in the low nibble of the final byte.
//! - **Binary Coded Decimal (BCD)** (`dfdl:binaryNumberRep = "bcd"`): unsigned
//!   pairs of decimal digits (`0..=9`) per byte with no sign nibble, optionally
//!   left-padded with `0x00` bytes to a fixed minimum byte length.
//! - **IBM 4690 Packed Decimal** (`dfdl:binaryNumberRep = "ibm4690Packed"`):
//!   big-endian nibble stream starting with zero or more `0xF` filler nibbles,
//!   an optional leading `0xD` negative sign nibble, and one or more decimal
//!   digit nibbles (`0..=9`).
//!
//! # Wire Layout
//!
//! ```text
//! Comp-3 Packed : [d0|d1] [d2|d3] ... [dn|sign]   (sign in 0xA..=0xF or 0x0)
//! BCD           : [d0|d1] [d2|d3] ... [dm|dn]     (all nibbles in 0..=9)
//! IBM 4690      : [0xF]* [0xD]? [d0] [d1] ... [dn] (byte-aligned with leading 0xF)
//! ```
//!
//! # Key Invariants
//!
//! - String-returning decoders (`decode_packed_decimal_checked`,
//!   `decode_ibm4690_packed_str`) preserve arbitrary precision without `i64`
//!   overflow, normalizing zero values to `"0"` and stripping leading zeros.
//! - Integer-returning decoders (`decode_packed_decimal_with_signs`,
//!   `decode_packed_decimal`, `decode_ibm4690_packed`) parse magnitudes as
//!   `u64` and special-case `i64::MIN` so `-(2^63)` decodes without overflow.
//! - Default IBM Comp-3 sign nibbles are `(pos=0xC, neg=0xD, unsigned=0xF,
//!   zero=0xC)` unless overridden via `dfdl:binaryPackedSignCodes`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
//!   (Binary integer and decimal length representations)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
//!   (Properties specific to Number with Binary Representation)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
//!   (Packed decimal, BCD, and IBM 4690 packed representations)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Parses and validates a 4-token `dfdl:binaryPackedSignCodes` string into
/// `(positive, negative, unsigned, zero)` nibble values.
///
/// Each token specifies the 4-bit hexadecimal nibble placed in the low nibble of
/// the final byte of an IBM Comp-3 packed decimal value. When `sign_codes_opt`
/// is `None`, callers should fall back to the DFDL default tuple
/// `(0x0C, 0x0D, 0x0F, 0x0C)`.
///
/// Enforces uppercase slot rules per DFDL 1.0 subsection 13.7.1.2:
/// - `pos` in `{A, C, E, F}` (represented as `0x0A`, `0x0C`, `0x0E`, `0x0F`)
/// - `neg` in `{B, D}` (represented as `0x0B`, `0x0D`)
/// - `unsigned` must be `F` (`0x0F`)
/// - `zero` in `{A, C, E, F, 0}` (`0x0A`, `0x0C`, `0x0E`, `0x0F`, `0x00`)
///
/// # Arguments
///
/// * `sign_codes_opt` - Optional whitespace-separated string of 4 uppercase
///   hex nibble tokens (`"<pos> <neg> <unsigned> <zero>"`).
///
/// # Returns
///
/// * `Ok(None)` when `sign_codes_opt` is `None`.
/// * `Ok(Some((p, n, u, z)))` containing the 4 validated nibble values in
///   `0x00..=0x0F`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `sign_codes_opt` does not
/// contain exactly 4 whitespace-separated tokens or if any token violates the
/// uppercase slot rules for its position.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn parse_packed_sign_codes(
    sign_codes_opt: Option<&str>,
) -> DFDLResult<Option<(u8, u8, u8, u8)>> {
    // None means the schema omitted dfdl:binaryPackedSignCodes; callers use defaults.
    let Some(sc) = sign_codes_opt else {
        return Ok(None);
    };
    // DFDL requires exactly 4 whitespace-delimited tokens: positive, negative, unsigned, zero.
    let parts: Vec<&str> = sc.split_whitespace().collect();
    let [p_str, n_str, u_str, z_str] = parts.as_slice() else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Invalid dfdl:binaryPackedSignCodes '{}' (must have 4 whitespace-separated nibbles)",
                sc
            ),
        ));
    };
    // Slot 0 (positive sign nibble): restricted to uppercase A, C, E, or F.
    let p = match *p_str {
        "A" => 0x0A,
        "C" => 0x0C,
        "E" => 0x0E,
        "F" => 0x0F,
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid positive code '{}' in dfdl:binaryPackedSignCodes '{}' (must be uppercase A, C, E, or F)",
                    p_str, sc
                ),
            ));
        }
    };
    // Slot 1 (negative sign nibble): restricted to uppercase B or D.
    let n = match *n_str {
        "B" => 0x0B,
        "D" => 0x0D,
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid negative code '{}' in dfdl:binaryPackedSignCodes '{}' (must be uppercase B or D)",
                    n_str, sc
                ),
            ));
        }
    };
    // Slot 2 (unsigned sign nibble): DFDL only permits uppercase F.
    let u = match *u_str {
        "F" => 0x0F,
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid unsigned code '{}' in dfdl:binaryPackedSignCodes '{}' (must be uppercase F)",
                    u_str, sc
                ),
            ));
        }
    };
    // Slot 3 (zero-value sign nibble): permits A, C, E, F, or 0 (non-standard zero packing).
    let z = match *z_str {
        "A" => 0x0A,
        "C" => 0x0C,
        "E" => 0x0E,
        "F" => 0x0F,
        "0" => 0x00,
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid zero code '{}' in dfdl:binaryPackedSignCodes '{}' (must be uppercase A, C, E, F, or 0)",
                    z_str, sc
                ),
            ));
        }
    };
    Ok(Some((p, n, u, z)))
}

/// Validates a packed-decimal sign nibble under `check_policy`, `decimal_signed`,
/// and optional `dfdl:binaryPackedSignCodes`.
///
/// Under `BinaryNumberCheckPolicy::Strict`, only the exact configured (or
/// default) nibble for the current signedness and zero/non-zero state is
/// accepted. Under `BinaryNumberCheckPolicy::Lax`, any standard IBM Comp-3
/// sign nibble (`0x0A..=0x0F`) is also accepted, while configured `zero`
/// nibble `0x00` is accepted when `all_zero` is `true`.
///
/// # Arguments
///
/// * `sign_nibble` - Low 4 bits (`0x00..=0x0F`) extracted from the final byte
///   of the packed decimal field.
/// * `all_zero` - `true` when every decimal digit nibble in the field is `0`,
///   enabling the `zero` sign slot (`z`).
/// * `sign_codes_opt` - Optional `dfdl:binaryPackedSignCodes` string; when
///   `None`, IBM defaults `(0x0C, 0x0D, 0x0F, 0x0C)` apply.
/// * `check_policy` - `BinaryNumberCheckPolicy` (`Strict` or `Lax`) controlling
///   whether non-configured IBM sign nibbles are accepted.
/// * `decimal_signed` - `true` when `dfdl:decimalSigned` is `"yes"`, `false`
///   when `"no"` (unsigned).
///
/// # Returns
///
/// `Ok(true)` if the sign nibble denotes a negative value, or `Ok(false)` if
/// non-negative or unsigned.
///
/// # Errors
///
/// * Returns `DFDLErrorKind::SchemaDefinition` if `sign_codes_opt` fails
///   validation in `parse_packed_sign_codes`.
/// * Returns `DFDLErrorKind::Parse` if `sign_nibble` is invalid for the
///   effective check policy, zero status, or if a negative sign nibble appears
///   when `decimal_signed` is `false`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn validate_packed_sign_nibble(
    sign_nibble: u8,
    all_zero: bool,
    sign_codes_opt: Option<&str>,
    check_policy: dfdl_types::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<bool> {
    let custom_signs = parse_packed_sign_codes(sign_codes_opt)?.map(|(p, n, u, z)| [p, n, u, z]);
    validate_packed_sign_nibble_parsed(
        sign_nibble,
        all_zero,
        custom_signs,
        check_policy,
        decimal_signed,
    )
}

/// Validates a packed-decimal sign nibble using pre-parsed `[positive, negative, unsigned, zero]`
/// nibble codes, avoiding runtime string splitting on every packed decimal element.
pub fn validate_packed_sign_nibble_parsed(
    sign_nibble: u8,
    all_zero: bool,
    custom_signs: Option<[u8; 4]>,
    check_policy: dfdl_types::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<bool> {
    // Resolve custom sign codes or default to IBM Comp-3 (C=pos, D=neg, F=unsigned, C=zero).
    let [p, n, u, z] = custom_signs.unwrap_or([0x0C, 0x0D, 0x0F, 0x0C]);
    // Classify sign nibble according to dfdl:binaryNumberCheckPolicy.
    let is_negative = match check_policy {
        dfdl_types::BinaryNumberCheckPolicy::Strict => {
            if !decimal_signed {
                // Unsigned strict mode (DFDL §13.7.1): only the unsigned nibble `u` is valid.
                if sign_nibble == u {
                    false
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Strict packed sign nibble 0x{:X} invalid for unsigned decimal (expected 0x{:X})",
                            sign_nibble, u
                        ),
                    ));
                }
            } else if all_zero {
                // Signed zero strict mode: accepts zero (`z`), positive (`p`), or negative (`n`).
                if sign_nibble == z || sign_nibble == p {
                    false
                } else if sign_nibble == n {
                    true
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Strict packed sign nibble 0x{:X} invalid for zero value (expected 0x{:X}, 0x{:X}, or 0x{:X})",
                            sign_nibble, z, p, n
                        ),
                    ));
                }
            } else if sign_nibble == n {
                // Signed non-zero strict mode: negative nibble matches `n`.
                true
            } else if sign_nibble == p {
                // Signed non-zero strict mode: positive nibble matches `p`.
                false
            } else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid sign nibble in packed decimal",
                ));
            }
        }
        dfdl_types::BinaryNumberCheckPolicy::Lax => {
            if let Some([cp, cn, cu, cz]) = custom_signs {
                // Lax mode with explicit sign codes checks configured slots first,
                // then falls back to all standard IBM Comp-3 sign nibbles.
                if sign_nibble == cn {
                    true
                } else if sign_nibble == cp || sign_nibble == cu || (all_zero && sign_nibble == cz)
                {
                    false
                } else if matches!(sign_nibble, 0x0D | 0x0B) {
                    true
                } else if matches!(sign_nibble, 0x0A | 0x0C | 0x0E | 0x0F) {
                    false
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        "Parse Error: Invalid sign nibble in packed decimal",
                    ));
                }
            } else {
                // Lax mode without custom sign codes accepts any standard IBM sign nibble:
                // 0xB and 0xD are negative; 0xA, 0xC, 0xE, 0xF are positive/unsigned.
                match sign_nibble {
                    0x0D | 0x0B => true,
                    0x0C | 0x0A | 0x0E | 0x0F => false,
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Invalid sign nibble in packed decimal",
                        ));
                    }
                }
            }
        }
    };
    // Even under Lax policy, a negative sign nibble violates dfdl:decimalSigned="no".
    if is_negative && !decimal_signed {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: Packed binary data is negative, but dfdl:decimalSigned is 'no'",
        ));
    }
    Ok(is_negative)
}

/// Decodes IBM Comp-3 Packed Decimal bytes into `(is_negative, unsigned_digits_string)`
/// without `i64` overflow.
///
/// Extracts all decimal digit nibbles in big-endian byte order (`2 * bytes.len() - 1`
/// digits total), validates that every digit nibble is in `0..=9`, validates the
/// trailing low sign nibble via `validate_packed_sign_nibble`, and strips
/// leading `'0'` characters while preserving `"0"` for zero values.
///
/// # Arguments
///
/// * `bytes` - Big-endian byte slice holding at least 1 byte (2 nibbles:
///   at least 1 digit nibble and 1 trailing sign nibble).
/// * `sign_codes_opt` - Optional `dfdl:binaryPackedSignCodes` string.
/// * `check_policy` - `BinaryNumberCheckPolicy` (`Strict` or `Lax`) passed to
///   sign-nibble validation.
/// * `decimal_signed` - Whether `dfdl:decimalSigned` is enabled (`"yes"`).
///
/// # Returns
///
/// `Ok((is_negative, digits))` where `digits` is a normalized non-empty ASCII
/// decimal string with no leading zeros (except `"0"` itself).
///
/// # Errors
///
/// * Returns `DFDLErrorKind::Parse` if `bytes` is empty, any digit nibble
///   exceeds `9`, or the trailing sign nibble fails `validate_packed_sign_nibble`.
/// * Returns `DFDLErrorKind::SchemaDefinition` if `sign_codes_opt` is malformed.
///
/// # Normative References
///
/// * [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn decode_packed_decimal_checked(
    bytes: &[u8],
    sign_codes_opt: Option<&str>,
    check_policy: dfdl_types::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<(bool, alloc::string::String)> {
    let custom_signs = parse_packed_sign_codes(sign_codes_opt)?.map(|(p, n, u, z)| [p, n, u, z]);
    decode_packed_decimal_checked_parsed(bytes, custom_signs, check_policy, decimal_signed)
}

/// Decodes a packed decimal byte slice using pre-parsed `[positive, negative, unsigned, zero]`
/// sign nibbles, avoiding runtime parsing of `dfdl:binaryPackedSignCodes`.
pub fn decode_packed_decimal_checked_parsed(
    bytes: &[u8],
    custom_signs: Option<[u8; 4]>,
    check_policy: dfdl_types::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    // A packed decimal requires at least 1 byte (1 digit nibble + 1 sign nibble).
    if bytes.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: Length in bits 0 out of range (Cannot decode empty packed decimal bytes)",
        ));
    }

    let len = bytes.len();
    // Reserve worst-case 2 ASCII characters per byte (last byte only contributes 1 digit).
    let mut digits = String::with_capacity(len.saturating_mul(2));
    // Track whether all decimal digits are 0 for the `zero` sign-code slot check.
    let mut all_zero = true;
    let mut sign_nibble = 0u8;

    for (idx, &byte) in bytes.iter().enumerate() {
        // Big-endian nibble extraction: high nibble precedes low nibble.
        let high_nibble = (byte >> 4) & 0x0F;
        let low_nibble = byte & 0x0F;

        if idx.saturating_add(1) < len {
            // Non-final byte: both nibbles must encode decimal digits 0..=9.
            if high_nibble > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Invalid high nibble in packed decimal",
                )
                .with_processing_kind(dfdl_types::error::ProcessingKind::InvalidPackedNibble));
            }
            if low_nibble > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Invalid low nibble in packed decimal",
                )
                .with_processing_kind(dfdl_types::error::ProcessingKind::InvalidPackedNibble));
            }
            if high_nibble != 0 || low_nibble != 0 {
                all_zero = false;
            }
            digits.push(core::char::from_digit(u32::from(high_nibble), 10).unwrap_or('0'));
            digits.push(core::char::from_digit(u32::from(low_nibble), 10).unwrap_or('0'));
        } else {
            // Final byte: high nibble is the least-significant digit; low nibble is the sign.
            if high_nibble > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Invalid high nibble in packed decimal sign byte",
                )
                .with_processing_kind(dfdl_types::error::ProcessingKind::InvalidPackedNibble));
            }
            if high_nibble != 0 {
                all_zero = false;
            }
            digits.push(core::char::from_digit(u32::from(high_nibble), 10).unwrap_or('0'));
            sign_nibble = low_nibble;
        }
    }

    // Validate the trailing sign nibble against policy, signedness, and all_zero state.
    let is_negative = validate_packed_sign_nibble_parsed(
        sign_nibble,
        all_zero,
        custom_signs,
        check_policy,
        decimal_signed,
    )?;

    // Normalize leading zeros while retaining "0" when all digits are zero.
    let trimmed = digits.trim_start_matches('0');
    let norm = if trimmed.is_empty() {
        String::from("0")
    } else {
        String::from(trimmed)
    };
    Ok((is_negative, norm))
}

/// Decodes IBM Comp-3 Packed Decimal bytes into an `i64` integer value.
///
/// When `sign_codes_opt` is `Some`, enforces that the trailing sign nibble
/// matches one of the 4 configured sign codes (`pos`, `neg`, `unsigned`, or
/// `zero` when the magnitude is zero). When `sign_codes_opt` is `None`,
/// accepts standard IBM Comp-3 sign nibbles under `BinaryNumberCheckPolicy::Lax`.
///
/// # Arguments
///
/// * `bytes` - Non-empty big-endian packed decimal byte slice.
/// * `sign_codes_opt` - Optional `dfdl:binaryPackedSignCodes` string of 4
///   whitespace-separated uppercase hex tokens (`pos neg unsigned zero`).
///
/// # Returns
///
/// The signed `i64` value represented by `bytes`, including `i64::MIN`
/// (`-9223372036854775808`).
///
/// # Errors
///
/// * Returns `DFDLErrorKind::SchemaDefinition` if `sign_codes_opt` is invalid.
/// * Returns `DFDLErrorKind::Parse` if `bytes` is empty, contains invalid digit
///   nibbles, or has an unrecognized/mismatched sign nibble.
/// * Returns `DFDLErrorKind::ArithmeticOverflow` (via `arithmetic_overflow`) if
///   the decoded magnitude exceeds `i64::MIN..=i64::MAX`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn decode_packed_decimal_with_signs(
    bytes: &[u8],
    sign_codes_opt: Option<&str>,
) -> DFDLResult<i64> {
    let parsed = parse_packed_sign_codes(sign_codes_opt)?.map(|(p, n, u, z)| [p, n, u, z]);
    decode_packed_decimal_with_parsed_signs(bytes, parsed)
}

/// Decodes a packed decimal integer using pre-parsed `[positive, negative, unsigned, zero]`
/// sign nibbles, avoiding runtime string parsing of `dfdl:binaryPackedSignCodes`.
pub fn decode_packed_decimal_with_parsed_signs(
    bytes: &[u8],
    parsed_signs: Option<[u8; 4]>,
) -> DFDLResult<i64> {
    // Preserve custom strict nibble checking when callers supply explicit sign codes.
    let (is_neg, digits) = if let Some([p, n, u, z]) = parsed_signs {
        // Check empty input before inspecting the trailing sign nibble directly.
        if bytes.is_empty() {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                "Parse Error: Length in bits 0 out of range (Cannot decode empty packed decimal bytes)",
            ));
        }
        // Extract normalized digits under Lax while preserving custom sign codes (e.g. zero `0x00`).
        let (base_neg, base_digits) = decode_packed_decimal_checked_parsed(
            bytes,
            Some([p, n, u, z]),
            dfdl_types::BinaryNumberCheckPolicy::Lax,
            true,
        )?;
        let last = bytes.last().copied().unwrap_or(0) & 0x0F;
        // Verify that the trailing sign nibble belongs to the caller's custom 4-tuple.
        if last == n {
            (base_digits != "0" || base_neg, base_digits)
        } else if last == p || last == u || (base_digits == "0" && last == z) {
            (false, base_digits)
        } else {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                "Parse Error: Invalid sign nibble in packed decimal",
            ));
        }
    } else {
        // Default IBM sign-nibble decoding in Lax mode.
        decode_packed_decimal_checked(bytes, None, dfdl_types::BinaryNumberCheckPolicy::Lax, true)?
    };
    // Parse unsigned magnitude as u64 first so i64::MIN (2^63) does not overflow prematurely.
    let abs_u64 = digits
        .parse::<u64>()
        .map_err(|_| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))?;
    if is_neg {
        // Special-case i64::MIN because its magnitude (2^63) exceeds i64::MAX (2^63 - 1).
        if abs_u64 == (i64::MIN as i128).unsigned_abs() as u64 {
            Ok(i64::MIN)
        } else if abs_u64 <= i64::MAX as u64 {
            (abs_u64 as i64)
                .checked_neg()
                .ok_or_else(|| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
        } else {
            Err(DFDLError::arithmetic_overflow(
                "Packed decimal integer overflow",
            ))
        }
    } else {
        // Positive values must fit in 0..=i64::MAX.
        i64::try_from(abs_u64)
            .map_err(|_| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
    }
}

/// Decodes IBM Comp-3 Packed Decimal bytes into an `i64` using default IBM
/// sign codes under `BinaryNumberCheckPolicy::Lax`.
///
/// Convenience wrapper around `decode_packed_decimal_with_signs(bytes, None)`.
///
/// # Arguments
///
/// * `bytes` - Non-empty big-endian packed decimal byte slice.
///
/// # Returns
///
/// The decoded signed `i64` integer value.
///
/// # Errors
///
/// Propagates any `DFDLErrorKind::Parse` or overflow error from
/// `decode_packed_decimal_with_signs`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn decode_packed_decimal(bytes: &[u8]) -> DFDLResult<i64> {
    decode_packed_decimal_with_signs(bytes, None)
}

/// Encodes an unsigned ASCII decimal digit string into Binary Coded Decimal
/// (BCD) bytes, with optional fixed-width zero-padding and overflow checking.
///
/// BCD packs two decimal digits per byte (`high_nibble << 4 | low_nibble`)
/// with no sign nibble. Odd digit counts are left-padded with a `'0'` nibble.
///
/// # Arguments
///
/// * `digits` - Unsigned ASCII decimal digit string (leading zeros are
///   normalized prior to packing; empty or all-zero input encodes as `"0"`).
/// * `min_bytes` - Optional target byte width. When `Some(n)` and the encoded
///   value requires fewer than `n` bytes, leading `0x00` bytes are prepended.
///
/// # Returns
///
/// A big-endian `Vec<u8>` containing the packed BCD representation.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `min_bytes` is `Some(n)` and the
/// minimal BCD representation of `digits` exceeds `n` bytes.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_bcd_digits(digits: &str, min_bytes: Option<usize>) -> DFDLResult<Vec<u8>> {
    use alloc::string::String;
    // Strip leading zeros so minimal representation width is accurate; keep "0" if empty.
    let stripped = digits.trim_start_matches('0');
    let mut digits_str = if stripped.is_empty() {
        String::from("0")
    } else {
        String::from(stripped)
    };
    // BCD requires an even number of nibbles (2 digits per byte), so left-pad odd lengths.
    if !digits_str.len().is_multiple_of(2) {
        digits_str.insert(0, '0');
    }
    let mut bytes = Vec::with_capacity(digits_str.len() / 2);
    let raw = digits_str.as_bytes();
    let mut i = 0usize;
    // Pack each adjacent digit pair into one big-endian byte.
    while i < raw.len() {
        let d1 = raw.get(i).copied().unwrap_or(b'0').saturating_sub(b'0');
        let d2 = raw
            .get(i.saturating_add(1))
            .copied()
            .unwrap_or(b'0')
            .saturating_sub(b'0');
        bytes.push((d1 << 4) | d2);
        i = i.saturating_add(2);
    }
    if let Some(target_len) = min_bytes {
        // Reject values that cannot fit in the requested fixed byte width.
        if bytes.len() > target_len {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} ({} bytes in BCD) exceeds specified length of {} bytes",
                    digits,
                    bytes.len(),
                    target_len
                ),
            ));
        }
        // Left-pad with 0x00 bytes when shorter than the target fixed length.
        if bytes.len() < target_len {
            let pad = target_len.saturating_sub(bytes.len());
            let mut padded = alloc::vec![0u8; pad];
            padded.extend_from_slice(&bytes);
            return Ok(padded);
        }
    }
    Ok(bytes)
}

/// Encodes an unsigned `u64` integer into Binary Coded Decimal (BCD) bytes.
///
/// Formats `value` as base-10 ASCII digits and delegates to `encode_bcd_digits`.
///
/// # Arguments
///
/// * `value` - Non-negative integer to encode.
/// * `min_bytes` - Optional target byte width; pads with leading `0x00` bytes
///   when wider than the minimal encoding.
///
/// # Returns
///
/// A big-endian `Vec<u8>` containing the packed BCD bytes.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `value` requires more than `min_bytes`
/// bytes in BCD.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_bcd(value: u64, min_bytes: Option<usize>) -> DFDLResult<Vec<u8>> {
    // Format magnitude in base-10 and delegate nibble packing and width enforcement.
    encode_bcd_digits(&alloc::format!("{}", value), min_bytes)
}

/// Encodes arbitrary decimal digits and sign into IBM Comp-3 Packed Decimal
/// bytes using `dfdl:binaryPackedSignCodes` and `dfdl:decimalSigned`.
///
/// Produces the minimal big-endian byte representation `(digits_nibbles + 1 sign nibble)`,
/// prepending a leading `'0'` nibble when the normalized digit count is even so
/// the total nibble count is even and byte-aligned.
///
/// # Arguments
///
/// * `digits` - Unsigned ASCII decimal digit string (leading zeros are stripped,
///   preserving `"0"` for zero).
/// * `is_neg` - Sign flag (`true` if negative). Ignored when normalized magnitude
///   is `"0"` and `decimal_signed` is `true` (uses the `zero` sign slot).
/// * `sign_codes_opt` - Optional `dfdl:binaryPackedSignCodes` string; defaults to
///   `(0x0C, 0x0D, 0x0F, 0x0C)`.
/// * `decimal_signed` - `true` when `dfdl:decimalSigned` is `"yes"`, `false`
///   when `"no"` (unsigned).
///
/// # Returns
///
/// A non-empty `Vec<u8>` whose final low nibble carries the selected sign code.
///
/// # Errors
///
/// * Returns `DFDLErrorKind::Unparse` if `is_neg` is `true` for a non-zero value
///   when `decimal_signed` is `false`.
/// * Returns `DFDLErrorKind::SchemaDefinition` if `sign_codes_opt` is invalid.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_packed_decimal_with_signs(
    digits: &str,
    is_neg: bool,
    sign_codes_opt: Option<&str>,
    decimal_signed: bool,
) -> DFDLResult<Vec<u8>> {
    let parsed = parse_packed_sign_codes(sign_codes_opt)?.map(|(p, n, u, z)| [p, n, u, z]);
    encode_packed_decimal_with_parsed_signs(digits, is_neg, parsed, decimal_signed)
}

/// Encodes a packed decimal integer using pre-parsed `[positive, negative, unsigned, zero]`
/// sign nibbles, avoiding runtime string parsing of `dfdl:binaryPackedSignCodes`.
pub fn encode_packed_decimal_with_parsed_signs(
    digits: &str,
    is_neg: bool,
    parsed_signs: Option<[u8; 4]>,
    decimal_signed: bool,
) -> DFDLResult<Vec<u8>> {
    use alloc::string::String;
    // Normalize leading zeros so byte count reflects minimal representation.
    let stripped = digits.trim_start_matches('0');
    let mut digits_str = if stripped.is_empty() {
        String::from("0")
    } else {
        String::from(stripped)
    };
    let is_zero = digits_str == "0";
    // Unsigned decimal elements cannot serialize non-zero negative magnitudes.
    if is_neg && !is_zero && !decimal_signed {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            "Unparse Error: Negative value cannot be unparsed when dfdl:decimalSigned is 'no'",
        ));
    }

    // Select the trailing sign nibble from custom sign codes or IBM defaults.
    let [p, n, u, z] = parsed_signs.unwrap_or([0x0C, 0x0D, 0x0F, 0x0C]);
    let sign_nibble = if !decimal_signed {
        u
    } else if is_zero {
        z
    } else if is_neg {
        n
    } else {
        p
    };

    // Since 1 nibble is reserved for the sign, an even digit count needs a leading '0' pad.
    if digits_str.len().is_multiple_of(2) {
        digits_str.insert(0, '0');
    }

    let raw = digits_str.as_bytes();
    let num_digits = raw.len();
    let mut bytes = Vec::with_capacity(num_digits.saturating_add(1) / 2);

    // Pack all full digit pairs preceding the final (digit, sign) byte.
    let mut i = 0usize;
    while i < num_digits.saturating_sub(1) {
        let d1 = raw.get(i).copied().unwrap_or(b'0').saturating_sub(b'0');
        let d2 = raw
            .get(i.saturating_add(1))
            .copied()
            .unwrap_or(b'0')
            .saturating_sub(b'0');
        bytes.push((d1 << 4) | d2);
        i = i.saturating_add(2);
    }

    // Pack the least-significant digit in the high nibble and sign code in the low nibble.
    let last_digit = raw.last().copied().unwrap_or(b'0').saturating_sub(b'0');
    bytes.push((last_digit << 4) | (sign_nibble & 0x0F));
    Ok(bytes)
}

/// Encodes a signed `i64` integer into IBM Comp-3 Packed Decimal bytes using
/// default signed IBM sign codes (`0xC` positive/zero, `0xD` negative).
///
/// Handles `i64::MIN` safely via `i64::unsigned_abs`.
///
/// # Arguments
///
/// * `value` - Signed 64-bit integer to serialize.
///
/// # Returns
///
/// Minimal big-endian `Vec<u8>` encoding `value` in Comp-3 packed decimal.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn encode_packed_decimal(value: i64) -> Vec<u8> {
    let is_neg = value < 0;
    // Use unsigned_abs() so i64::MIN (-2^63) formats without signed overflow.
    let digits_str = alloc::format!("{}", value.unsigned_abs());
    encode_packed_decimal_with_signs(&digits_str, is_neg, None, true).unwrap_or_default()
}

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
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: Length in bits 0 out of range (Insufficient binary data for IBM 4690 packed decimal)",
        )
        .with_processing_kind(dfdl_types::error::ProcessingKind::InsufficientData));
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
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        "Unexpected 0xF pad nibble after digits in IBM 4690 packed decimal",
                    )
                    .with_processing_kind(dfdl_types::error::ProcessingKind::InvalidPackedNibble));
                }
            } else if nibble == 0x0D {
                // Leading 0xD denotes negative and may appear at most once before digits.
                if saw_digits || is_negative {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        "Unexpected 0xD sign nibble in IBM 4690 packed decimal",
                    )
                    .with_processing_kind(dfdl_types::error::ProcessingKind::InvalidPackedNibble));
                }
                is_negative = true;
            } else if nibble <= 9 {
                // Decimal digit nibble: locks out subsequent 0xF or 0xD nibbles.
                saw_digits = true;
                digits.push(core::char::from_digit(u32::from(nibble), 10).unwrap_or('0'));
            } else {
                // Nibbles 0xA, 0xB, 0xC, and 0xE are illegal in IBM 4690 packed format.
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Invalid nibble in IBM 4690 packed decimal",
                )
                .with_processing_kind(dfdl_types::error::ProcessingKind::InvalidPackedNibble));
            }
        }
    }

    // DFDL §13.7.1.3 / T2-P0-5: All-0xF filler without any digit nibble is invalid.
    if !saw_digits {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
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
    // Parse magnitude as u64 first so -(2^63) can be mapped cleanly to i64::MIN.
    let abs_u64 = digits
        .parse::<u64>()
        .map_err(|_| DFDLError::arithmetic_overflow("IBM 4690 packed decimal overflow"))?;
    if is_neg {
        // Explicit i64::MIN check because 2^63 does not fit in positive i64.
        if abs_u64 == (i64::MIN as i128).unsigned_abs() as u64 {
            Ok(i64::MIN)
        } else if abs_u64 <= i64::MAX as u64 {
            (abs_u64 as i64)
                .checked_neg()
                .ok_or_else(|| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
        } else {
            Err(DFDLError::arithmetic_overflow(
                "IBM 4690 packed decimal overflow",
            ))
        }
    } else {
        // Non-negative value must fit in 0..=i64::MAX.
        i64::try_from(abs_u64)
            .map_err(|_| DFDLError::arithmetic_overflow("IBM 4690 packed decimal overflow"))
    }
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies strict unsigned packed decimal rejects signed-zero nibble `0x0C` (DFDL §13.7.1).
    #[test]
    fn test_strict_unsigned_packed_rejects_signed_zero_nibble() {
        let policy = dfdl_types::BinaryNumberCheckPolicy::Strict;
        assert!(validate_packed_sign_nibble(0x0F, true, None, policy, false).is_ok());
        assert!(validate_packed_sign_nibble(0x0C, true, None, policy, false).is_err());
        assert!(validate_packed_sign_nibble(0x0C, true, None, policy, true).is_ok());
    }

    /// Verifies Comp-3 packed decimal encoding and decoding roundtrips, sign nibbles, and digit validation.
    #[test]
    fn test_packed_decimal_codecs_roundtrip() {
        assert_eq!(encode_packed_decimal(12345), alloc::vec![0x12, 0x34, 0x5C]);
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5C]).unwrap(), 12345);
        assert_eq!(encode_packed_decimal(-12345), alloc::vec![0x12, 0x34, 0x5D]);
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5D]).unwrap(), -12345);
        assert_eq!(encode_packed_decimal(0), alloc::vec![0x0C]);
        assert_eq!(decode_packed_decimal(&[0x0C]).unwrap(), 0);
        assert_eq!(encode_packed_decimal(1234), alloc::vec![0x01, 0x23, 0x4C]);
        assert_eq!(decode_packed_decimal(&[0x01, 0x23, 0x4C]).unwrap(), 1234);
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5F]).unwrap(), 12345);
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5B]).unwrap(), -12345);
        assert!(decode_packed_decimal(&[0x1A, 0x34, 0x5C]).is_err());
    }

    /// Verifies IBM 4690 packed decimal decoding and encoding with `0xD` sign and `0xF` padding nibbles.
    #[test]
    fn test_ibm4690_packed_codecs_roundtrip() {
        assert_eq!(decode_ibm4690_packed(&[0xD1, 0x23]).unwrap(), -123);
        assert_eq!(decode_ibm4690_packed(&[0x12, 0x34]).unwrap(), 1234);
        assert_eq!(decode_ibm4690_packed(&[0xF1, 0x23]).unwrap(), 123);
        let enc_neg = encode_ibm4690_packed(-123);
        assert_eq!(decode_ibm4690_packed(&enc_neg).unwrap(), -123);
        let enc_pos = encode_ibm4690_packed(1234);
        assert_eq!(decode_ibm4690_packed(&enc_pos).unwrap(), 1234);
        assert_eq!(encode_ibm4690_packed(42).len(), 1);
        assert_eq!(encode_ibm4690_packed(-42).len(), 2);
    }

    /// Verifies unsigned BCD encoding, leading-zero byte padding, and `min_bytes` overflow detection.
    #[test]
    fn test_encode_bcd() {
        assert_eq!(encode_bcd(3, None).unwrap(), alloc::vec![0x03]);
        assert_eq!(encode_bcd(123, None).unwrap(), alloc::vec![0x01, 0x23]);
        assert_eq!(encode_bcd(12, None).unwrap(), alloc::vec![0x12]);
        assert_eq!(
            encode_bcd(11, Some(4)).unwrap(),
            alloc::vec![0x00, 0x00, 0x00, 0x11]
        );
        assert_eq!(
            encode_bcd(42, Some(3)).unwrap(),
            alloc::vec![0x00, 0x00, 0x42]
        );
        assert_eq!(encode_bcd(42, Some(1)).unwrap(), alloc::vec![0x42]);
        assert!(encode_bcd(12345, Some(2)).is_err());
        assert!(encode_bcd(12345, Some(1)).is_err());
    }

    /// Verifies custom sign codes, zero-sign nibbles (`0`/`E`), and error branches.
    #[test]
    fn test_packed_sign_codes_and_error_branches() {
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D F C")).unwrap(),
            123
        );
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3D], Some("C D F C")).unwrap(),
            -123
        );
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3B], Some("C D F C")).is_err());
        assert!(decode_packed_decimal_with_signs(&[], None).is_err());
        assert!(decode_packed_decimal(&[0xF1, 0x2C]).is_err());
        assert!(decode_packed_decimal(&[0x1F, 0x2C]).is_err());
        assert!(decode_packed_decimal(&[0x12, 0xFC]).is_err());
        assert!(decode_packed_decimal(&[0x12, 0x31]).is_err());
        assert!(decode_ibm4690_packed(&[]).is_err());
        assert!(decode_ibm4690_packed(&[0x12, 0xF3]).is_err());
        assert!(decode_ibm4690_packed(&[0xD1, 0xD2]).is_err());
        assert!(decode_ibm4690_packed(&[0x1A, 0x23]).is_err());
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D")).is_err());
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3E], Some("C D F C")).is_err());
        assert_eq!(decode_packed_decimal(&[0x12, 0x3B]), Ok(-123));
        assert_eq!(decode_packed_decimal(&[0x12, 0x3A]), Ok(123));
        assert_eq!(decode_packed_decimal(&[0x12, 0x3E]), Ok(123));
        let huge_packed = [
            0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9C,
        ];
        assert!(decode_packed_decimal(&huge_packed).is_err());
        let mut huge_ibm = alloc::vec![0x0D];
        huge_ibm.extend_from_slice(&[
            0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99,
        ]);
        assert!(decode_ibm4690_packed(&huge_ibm).is_err());
        assert!(validate_packed_sign_nibble(
            0x0C,
            true,
            Some("C D F C"),
            dfdl_types::BinaryNumberCheckPolicy::Strict,
            false,
        )
        .is_err());
        assert!(validate_packed_sign_nibble(
            0x0F,
            true,
            Some("C D F C"),
            dfdl_types::BinaryNumberCheckPolicy::Strict,
            false,
        )
        .is_ok());
        assert_eq!(
            validate_packed_sign_nibble(
                0x0D,
                false,
                Some("D C F D"),
                dfdl_types::BinaryNumberCheckPolicy::Lax,
                true,
            )
            .unwrap_err()
            .kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );
        assert!(!validate_packed_sign_nibble(
            0x0A,
            false,
            Some("A B F A"),
            dfdl_types::BinaryNumberCheckPolicy::Lax,
            true,
        )
        .unwrap());
        assert!(validate_packed_sign_nibble(
            0x0B,
            false,
            Some("A B F A"),
            dfdl_types::BinaryNumberCheckPolicy::Lax,
            true,
        )
        .unwrap());
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x00], Some("C D F 0")).unwrap(),
            0
        );
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x0E], Some("C D F E")).unwrap(),
            0
        );
        assert!(decode_packed_decimal_with_signs(&[0x1E], Some("C D F E")).is_err());
    }
}
