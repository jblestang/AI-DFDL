//! Packed decimal, BCD, and IBM 4690 packed codecs (DFDL §13.7).
//!
//! Normative reference: [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147), [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Parses and validates a 4-token `dfdl:binaryPackedSignCodes` string into
/// `(positive, negative, unsigned, zero)` nibbles per DFDL §13.7.1.2.
///
/// Enforces uppercase slot rules: `pos ∈ {A,C,E,F}`, `neg ∈ {B,D}`,
/// `unsigned == F`, and `zero ∈ {A,C,E,F,0}`.
pub fn parse_packed_sign_codes(sign_codes_opt: Option<&str>) -> DFDLResult<Option<(u8, u8, u8, u8)>> {
    let Some(sc) = sign_codes_opt else {
        return Ok(None);
    };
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

/// Validates a packed-decimal sign nibble under `check_policy`, `decimal_signed`, and `sign_codes_opt`.
///
/// Returns `Ok(true)` if the sign nibble denotes negative, `Ok(false)` otherwise.
pub fn validate_packed_sign_nibble(
    sign_nibble: u8,
    all_zero: bool,
    sign_codes_opt: Option<&str>,
    check_policy: crate::schema::ir::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<bool> {
    let custom_signs = parse_packed_sign_codes(sign_codes_opt)?;
    let (p, n, u, z) = custom_signs.unwrap_or((0x0C, 0x0D, 0x0F, 0x0C));
    let is_negative = match check_policy {
        crate::schema::ir::BinaryNumberCheckPolicy::Strict => {
            if !decimal_signed {
                if sign_nibble == u || (all_zero && sign_nibble == z) {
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
                true
            } else if sign_nibble == p {
                false
            } else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid sign nibble in packed decimal",
                ));
            }
        }
        crate::schema::ir::BinaryNumberCheckPolicy::Lax => {
            if let Some((cp, cn, cu, cz)) = custom_signs {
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
    if is_negative && !decimal_signed {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: Packed binary data is negative, but dfdl:decimalSigned is 'no'",
        ));
    }
    Ok(is_negative)
}

/// Decodes IBM Comp-3 Packed Decimal bytes into `(is_negative, unsigned_digits_string)` without `i64` overflow.
///
/// Enforces `check_policy` (`Strict` vs `Lax`) and `decimal_signed` against `binaryPackedSignCodes`.
pub fn decode_packed_decimal_checked(
    bytes: &[u8],
    sign_codes_opt: Option<&str>,
    check_policy: crate::schema::ir::BinaryNumberCheckPolicy,
    decimal_signed: bool,
) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    if bytes.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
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
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Invalid high nibble in packed decimal",
                ));
            }
            if low_nibble > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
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
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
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

    let is_negative = validate_packed_sign_nibble(
        sign_nibble,
        all_zero,
        sign_codes_opt,
        check_policy,
        decimal_signed,
    )?;

    let trimmed = digits.trim_start_matches('0');
    let norm = if trimmed.is_empty() {
        String::from("0")
    } else {
        String::from(trimmed)
    };
    Ok((is_negative, norm))
}

/// Decodes IBM Comp-3 Packed Decimal bytes into an integer value according to DFDL §13.7.1.1.
/// If `sign_codes_opt` is provided, it must be four whitespace-separated hex characters:
/// positive, negative, unsigned, zero.
pub fn decode_packed_decimal_with_signs(
    bytes: &[u8],
    sign_codes_opt: Option<&str>,
) -> DFDLResult<i64> {
    // Preserve custom strict nibble checking when callers supply explicit sign codes.
    let (is_neg, digits) = if let Some(sc) = sign_codes_opt {
        if let Some((p, n, u, z)) = parse_packed_sign_codes(Some(sc))? {
            if bytes.is_empty() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Parse Error: Length in bits 0 out of range (Cannot decode empty packed decimal bytes)",
                ));
            }
            let (base_neg, base_digits) = decode_packed_decimal_checked(
                bytes,
                Some(sc),
                crate::schema::ir::BinaryNumberCheckPolicy::Lax,
                true,
            )?;
            let last = bytes.last().copied().unwrap_or(0) & 0x0F;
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
            decode_packed_decimal_checked(
                bytes,
                None,
                crate::schema::ir::BinaryNumberCheckPolicy::Lax,
                true,
            )?
        }
    } else {
        decode_packed_decimal_checked(
            bytes,
            None,
            crate::schema::ir::BinaryNumberCheckPolicy::Lax,
            true,
        )?
    };
    let abs_u64 = digits
        .parse::<u64>()
        .map_err(|_| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))?;
    if is_neg {
        if abs_u64 == (i64::MIN as i128).unsigned_abs() as u64 {
            Ok(i64::MIN)
        } else if abs_u64 <= i64::MAX as u64 {
            (abs_u64 as i64)
                .checked_neg()
                .ok_or_else(|| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
        } else {
            Err(DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
        }
    } else {
        i64::try_from(abs_u64)
            .map_err(|_| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
    }
}

/// Decodes IBM Comp-3 Packed Decimal bytes into an integer value according to DFDL §13.7.
pub fn decode_packed_decimal(bytes: &[u8]) -> DFDLResult<i64> {
    decode_packed_decimal_with_signs(bytes, None)
}

/// Encodes an unsigned decimal digit string into BCD bytes according to DFDL §13.7.1.4.
pub fn encode_bcd_digits(digits: &str, min_bytes: Option<usize>) -> DFDLResult<Vec<u8>> {
    use alloc::string::String;
    let stripped = digits.trim_start_matches('0');
    let mut digits_str = if stripped.is_empty() {
        String::from("0")
    } else {
        String::from(stripped)
    };
    if !digits_str.len().is_multiple_of(2) {
        digits_str.insert(0, '0');
    }
    let mut bytes = Vec::with_capacity(digits_str.len() / 2);
    let raw = digits_str.as_bytes();
    let mut i = 0usize;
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
        if bytes.len() < target_len {
            let pad = target_len.saturating_sub(bytes.len());
            let mut padded = alloc::vec![0u8; pad];
            padded.extend_from_slice(&bytes);
            return Ok(padded);
        }
    }
    Ok(bytes)
}

/// Encodes an unsigned integer into BCD (Binary Coded Decimal) bytes according to DFDL §13.7.1.4.
pub fn encode_bcd(value: u64, min_bytes: Option<usize>) -> DFDLResult<Vec<u8>> {
    encode_bcd_digits(&alloc::format!("{}", value), min_bytes)
}

/// Encodes arbitrary decimal digits into IBM Comp-3 Packed Decimal bytes using `binaryPackedSignCodes`.
pub fn encode_packed_decimal_with_signs(
    digits: &str,
    is_neg: bool,
    sign_codes_opt: Option<&str>,
    decimal_signed: bool,
) -> DFDLResult<Vec<u8>> {
    use alloc::string::String;
    let stripped = digits.trim_start_matches('0');
    let mut digits_str = if stripped.is_empty() {
        String::from("0")
    } else {
        String::from(stripped)
    };
    let is_zero = digits_str == "0";
    if is_neg && !is_zero && !decimal_signed {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            "Unparse Error: Negative value cannot be unparsed when dfdl:decimalSigned is 'no'",
        ));
    }

    let (p, n, u, z) =
        parse_packed_sign_codes(sign_codes_opt)?.unwrap_or((0x0C, 0x0D, 0x0F, 0x0C));
    let sign_nibble = if !decimal_signed {
        u
    } else if is_zero {
        z
    } else if is_neg {
        n
    } else {
        p
    };

    if digits_str.len().is_multiple_of(2) {
        digits_str.insert(0, '0');
    }

    let raw = digits_str.as_bytes();
    let num_digits = raw.len();
    let mut bytes = Vec::with_capacity(num_digits.saturating_add(1) / 2);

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

    let last_digit = raw.last().copied().unwrap_or(b'0').saturating_sub(b'0');
    bytes.push((last_digit << 4) | (sign_nibble & 0x0F));
    Ok(bytes)
}

/// Encodes an integer value into IBM Comp-3 Packed Decimal bytes according to DFDL §13.7.
pub fn encode_packed_decimal(value: i64) -> Vec<u8> {
    let is_neg = value < 0;
    let digits_str = alloc::format!("{}", value.unsigned_abs());
    encode_packed_decimal_with_signs(&digits_str, is_neg, None, true).unwrap_or_default()
}

/// Decodes IBM 4690 Packed Decimal bytes into `(is_negative, unsigned_digits_string)` without overflow.
pub fn decode_ibm4690_packed_str(bytes: &[u8]) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    if bytes.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: Length in bits 0 out of range (Insufficient binary data for IBM 4690 packed decimal)",
        ));
    }

    let mut is_negative = false;
    let mut saw_digits = false;
    let mut digits = String::with_capacity(bytes.len().saturating_mul(2));

    for &byte in bytes {
        let nibbles = [(byte >> 4) & 0x0F, byte & 0x0F];
        for &nibble in &nibbles {
            if nibble == 0x0F {
                // Leading 0xF before digits/sign is IBM 4690 filler padding.
                if saw_digits || is_negative {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        "Unexpected 0xF pad nibble after digits in IBM 4690 packed decimal",
                    ));
                }
            } else if nibble == 0x0D {
                if saw_digits || is_negative {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        "Unexpected 0xD sign nibble in IBM 4690 packed decimal",
                    ));
                }
                is_negative = true;
            } else if nibble <= 9 {
                saw_digits = true;
                digits.push(core::char::from_digit(u32::from(nibble), 10).unwrap_or('0'));
            } else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Invalid nibble in IBM 4690 packed decimal",
                ));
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

    let trimmed = digits.trim_start_matches('0');
    let norm = if trimmed.is_empty() {
        String::from("0")
    } else {
        String::from(trimmed)
    };
    Ok((is_negative, norm))
}

/// Decodes an integer or decimal from IBM 4690 Packed Decimal format according to DFDL §13.7.1.3.
pub fn decode_ibm4690_packed(bytes: &[u8]) -> DFDLResult<i64> {
    let (is_neg, digits) = decode_ibm4690_packed_str(bytes)?;
    let abs_u64 = digits
        .parse::<u64>()
        .map_err(|_| DFDLError::arithmetic_overflow("IBM 4690 packed decimal overflow"))?;
    if is_neg {
        if abs_u64 == (i64::MIN as i128).unsigned_abs() as u64 {
            Ok(i64::MIN)
        } else if abs_u64 <= i64::MAX as u64 {
            (abs_u64 as i64)
                .checked_neg()
                .ok_or_else(|| DFDLError::arithmetic_overflow("Packed decimal integer overflow"))
        } else {
            Err(DFDLError::arithmetic_overflow("IBM 4690 packed decimal overflow"))
        }
    } else {
        i64::try_from(abs_u64)
            .map_err(|_| DFDLError::arithmetic_overflow("IBM 4690 packed decimal overflow"))
    }
}

/// Encodes decimal digits and sign into IBM 4690 Packed Decimal bytes.
pub fn encode_ibm4690_packed_digits(digits: &str, is_neg: bool) -> Vec<u8> {
    use alloc::string::String;
    let stripped = digits.trim_start_matches('0');
    let digits_str = if stripped.is_empty() { "0" } else { stripped };
    let is_zero = digits_str == "0";

    let mut nibble_str = String::with_capacity(digits_str.len().saturating_add(2));
    if is_neg && !is_zero {
        nibble_str.push('D');
    }
    nibble_str.push_str(digits_str);
    if !nibble_str.len().is_multiple_of(2) {
        nibble_str.insert(0, 'F');
    }

    let mut bytes = Vec::with_capacity(nibble_str.len() / 2);
    let chars: Vec<char> = nibble_str.chars().collect();
    let mut i = 0usize;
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

/// Encodes an integer value into IBM 4690 Packed Decimal format according to DFDL §13.7.1.3.
pub fn encode_ibm4690_packed(value: i64) -> Vec<u8> {
    let is_neg = value < 0;
    let digits_str = alloc::format!("{}", value.unsigned_abs());
    encode_ibm4690_packed_digits(&digits_str, is_neg)
}

