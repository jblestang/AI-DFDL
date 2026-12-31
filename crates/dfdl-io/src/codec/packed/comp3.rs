//! IBM Comp-3 Packed Decimal encoding, decoding, and sign-code validation (`DFDL 1.0 §13.7.1`).

use alloc::string::String;
use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLResult};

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
        return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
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
            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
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
            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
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
            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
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
            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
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
    // Resolve custom sign codes or default to IBM Comp-3 (C=pos, D=neg, F=unsigned, C=zero).
    let custom_signs = parse_packed_sign_codes(sign_codes_opt)?;
    let (p, n, u, z) = custom_signs.unwrap_or((0x0C, 0x0D, 0x0F, 0x0C));
    // Classify sign nibble according to dfdl:binaryNumberCheckPolicy.
    let is_negative = match check_policy {
        dfdl_types::BinaryNumberCheckPolicy::Strict => {
            if !decimal_signed {
                // Unsigned strict mode (DFDL §13.7.1): only the unsigned nibble `u` is valid.
                if sign_nibble == u {
                    false
                } else {
                    return Err(DFDLError::parse(dfdl_types::ParseKind::InvalidPackedNibble,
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
                    return Err(DFDLError::parse(dfdl_types::ParseKind::InvalidPackedNibble,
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
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidPackedNibble,
                    "Parse Error: Invalid sign nibble in packed decimal",
                ));
            }
        }
        dfdl_types::BinaryNumberCheckPolicy::Lax => {
            if let Some((cp, cn, cu, cz)) = custom_signs {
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
                    return Err(DFDLError::parse(
                        dfdl_types::ParseKind::InvalidPackedNibble,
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
                        return Err(DFDLError::parse(
                            dfdl_types::ParseKind::InvalidPackedNibble,
                            "Parse Error: Invalid sign nibble in packed decimal",
                        ));
                    }
                }
            }
        }
        _ => {
            return Err(DFDLError::internal_invariant(
                "Unsupported BinaryNumberCheckPolicy",
            ));
        }
    };
    // Even under Lax policy, a negative sign nibble violates dfdl:decimalSigned="no".
    if is_negative && !decimal_signed {
        return Err(DFDLError::parse(
            dfdl_types::ParseKind::InvalidPackedNibble,
            "Parse Error: Packed binary data is negative, but dfdl:decimalSigned is 'no'",
        ));
    }
    Ok(is_negative)
}

/// Extracts normalized decimal digits, an `all_zero` flag, and the raw trailing sign nibble
/// from IBM Comp-3 packed decimal bytes without parsing `binaryPackedSignCodes`.
fn decode_packed_digits_and_sign(bytes: &[u8]) -> DFDLResult<(String, bool, u8)> {
    if bytes.is_empty() {
        return Err(DFDLError::parse(
            dfdl_types::ParseKind::InvalidPackedNibble,
            "Parse Error: Length in bits 0 out of range (Cannot decode empty packed decimal bytes)",
        ));
    }

    let len = bytes.len();
    let mut digits = String::with_capacity(len.saturating_mul(2));
    let mut all_zero = true;
    let mut sign_nibble = 0u8;

    for (idx, &byte) in bytes.iter().enumerate() {
        let high_nibble = (byte >> 4) & 0x0F;
        let low_nibble = byte & 0x0F;
        if idx.saturating_add(1) < len {
            if high_nibble > 9 {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidPackedNibble,
                    "Invalid high nibble in packed decimal",
                ));
            }
            if low_nibble > 9 {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidPackedNibble,
                    "Invalid low nibble in packed decimal",
                ));
            }
            if high_nibble != 0 || low_nibble != 0 {
                all_zero = false;
            }
            digits.push(core::char::from_digit(u32::from(high_nibble), 10).unwrap_or('0'));
            digits.push(core::char::from_digit(u32::from(low_nibble), 10).unwrap_or('0'));
        } else {
            if high_nibble > 9 {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidPackedNibble,
                    "Invalid high nibble in packed decimal sign byte",
                ));
            }
            if high_nibble != 0 {
                all_zero = false;
            }
            digits.push(core::char::from_digit(u32::from(high_nibble), 10).unwrap_or('0'));
            sign_nibble = low_nibble;
        }
    }

    let trimmed = digits.trim_start_matches('0');
    let norm = if trimmed.is_empty() {
        String::from("0")
    } else {
        String::from(trimmed)
    };
    Ok((norm, all_zero, sign_nibble))
}

/// Decodes IBM Comp-3 Packed Decimal bytes into `(is_negative, normalized_digits)`.
///
/// Validates digit nibbles and checks the trailing sign nibble against `check_policy`,
/// `decimal_signed`, and optional `sign_codes_opt` (`DFDL 1.0 §12.1.3`, `§13.7.1`).
pub fn decode_packed_decimal_checked(
    bytes: &[u8],
    sign_codes_opt: Option<&str>,
    check_policy: dfdl_types::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<(bool, String)> {
    let (norm, all_zero, sign_nibble) = decode_packed_digits_and_sign(bytes)?;
    let is_negative = validate_packed_sign_nibble(
        sign_nibble,
        all_zero,
        sign_codes_opt,
        check_policy,
        decimal_signed,
    )?;
    Ok((is_negative, norm))
}

/// Decodes IBM Comp-3 Packed Decimal bytes into an `i64` integer value.
///
/// Parses `sign_codes_opt` at most once and delegates `i64` range conversion to
/// `parse_signed_digits_to_i64` (`DFDL 1.0 §13.7.1`).
pub fn decode_packed_decimal_with_signs(
    bytes: &[u8],
    sign_codes_opt: Option<&str>,
) -> DFDLResult<i64> {
    let parsed_signs = parse_packed_sign_codes(sign_codes_opt)?;
    let (digits, all_zero, sign_nibble) = decode_packed_digits_and_sign(bytes)?;
    let is_neg = if let Some((p, n, u, z)) = parsed_signs {
        if sign_nibble == n {
            !all_zero
        } else if sign_nibble == p || sign_nibble == u || (all_zero && sign_nibble == z) {
            false
        } else {
            return Err(DFDLError::parse(
                dfdl_types::ParseKind::InvalidPackedNibble,
                "Parse Error: Invalid sign nibble in packed decimal",
            ));
        }
    } else {
        validate_packed_sign_nibble(
            sign_nibble,
            all_zero,
            None,
            dfdl_types::BinaryNumberCheckPolicy::Lax,
            true,
        )?
    };
    super::parse_signed_digits_to_i64(is_neg, &digits, "Packed decimal integer overflow")
}

/// Decodes IBM Comp-3 Packed Decimal bytes into an `i64` using default IBM sign codes
/// under `BinaryNumberCheckPolicy::Lax`.
pub fn decode_packed_decimal(bytes: &[u8]) -> DFDLResult<i64> {
    decode_packed_decimal_with_signs(bytes, None)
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
        return Err(DFDLError::unparse(
            dfdl_types::UnparseKind::ValueOutOfRange,
            "Unparse Error: Negative value cannot be unparsed when dfdl:decimalSigned is 'no'",
        ));
    }

    // Select the trailing sign nibble from custom sign codes or IBM defaults.
    let (p, n, u, z) = parse_packed_sign_codes(sign_codes_opt)?.unwrap_or((0x0C, 0x0D, 0x0F, 0x0C));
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

