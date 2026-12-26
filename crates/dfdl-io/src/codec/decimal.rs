//! Arbitrary-precision decimal scaling and lexical comparison helpers.
//!
//! # Architecture Role
//!
//! Provides exact base-10 string manipulation for `dfdl-core` binary, packed,
//! BCD, and zoned decimal codecs as well as XPath/expression numeric
//! comparisons. Operating directly on ASCII decimal digit slices avoids the
//! 53-bit significand precision loss and overflow limits of IEEE 754 `f64`
//! when handling `xs:decimal` or `xs:integer` Infoset strings.
//!
//! # Key Invariants
//!
//! - Input strings accept optional surrounding whitespace (via `str::trim`)
//!   and an optional leading `+` or `-` sign, followed by fixed-point base-10
//!   digits with at most one `.` separator. Scientific notation (`e`/`E`) is
//!   rejected.
//! - Zero values (`0`, `-0`, `0.00`, `-0.0`) are canonicalized to non-negative
//!   (`is_negative == false`) by `scale_decimal_string_exact` and
//!   `parse_decimal_parts`.
//! - Scaling by `dfdl:binaryDecimalVirtualPoint` never rounds or truncates
//!   non-zero digits; any loss of significant digits fails unparsing.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) — Simple Types (`xs:decimal`, `xs:integer`)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryDecimalVirtualPoint` scaling
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:decimal` lexical representation
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Numeric comparison semantics

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Converts an arbitrary-precision non-negative base-10 integer digit string into `radix` (2..=36).
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`)
pub fn convert_big_dec_to_radix(digits: &str, radix: u32) -> String {
    let mut cur: Vec<u8> = digits
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b.saturating_sub(b'0'))
        .collect();
    if cur.is_empty() || cur.iter().all(|&d| d == 0) {
        return String::from("0");
    }
    let r = radix.max(2);
    let mut out_digits: Vec<char> = Vec::new();
    while !cur.is_empty() {
        let mut next: Vec<u8> = Vec::with_capacity(cur.len());
        let mut rem: u32 = 0;
        for &d in &cur {
            let acc = rem.saturating_mul(10).saturating_add(u32::from(d));
            let q = acc.checked_div(r).unwrap_or(0);
            rem = acc.checked_rem(r).unwrap_or(0);
            if !next.is_empty() || q > 0 {
                next.push(q as u8);
            }
        }
        out_digits.push(char::from_digit(rem, r).unwrap_or('0'));
        cur = next;
    }
    out_digits.into_iter().rev().collect()
}

/// Encodes an arbitrary-precision base-10 integer string into two's-complement bytes.
///
/// Supports optional fixed `num_bytes` width checking (rejecting significant-bit overflow),
/// signed vs. unsigned range validation, and big-endian vs. little-endian byte ordering.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
pub fn decimal_digits_to_twos_complement_bytes(
    is_neg: bool,
    digits: &str,
    num_bytes: Option<usize>,
    signed: bool,
    is_be: bool,
) -> DFDLResult<Vec<u8>> {
    let is_zero = digits.bytes().all(|b| b == b'0');
    if !signed && is_neg && !is_zero {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Negative xs:decimal cannot be unparsed when decimalSigned='no'",
        ));
    }
    let mut work: Vec<u8> = digits.bytes().map(|b| b.saturating_sub(b'0')).collect();
    let mut le_bytes = Vec::<u8>::new();
    while work.iter().any(|&d| d != 0) {
        let mut rem: u16 = 0;
        let mut next = Vec::with_capacity(work.len());
        let mut started = false;
        for d in work {
            let cur = rem.saturating_mul(10).saturating_add(u16::from(d));
            let q = (cur / 256) as u8;
            rem = cur % 256;
            if q != 0 || started {
                started = true;
                next.push(q);
            }
        }
        le_bytes.push(rem as u8);
        work = next;
    }
    if le_bytes.is_empty() {
        le_bytes.push(0);
    }

    let mut be_bytes = le_bytes;
    be_bytes.reverse();

    let effective_neg = is_neg && be_bytes.iter().any(|&b| b != 0);
    if effective_neg {
        if (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0 {
            let is_min_pow2 =
                be_bytes.first().copied() == Some(0x80) && be_bytes.iter().skip(1).all(|&b| b == 0);
            if !is_min_pow2 {
                be_bytes.insert(0, 0);
            }
        }
        for b in &mut be_bytes {
            *b = !*b;
        }
        let mut carry = 1u16;
        for b in be_bytes.iter_mut().rev() {
            let sum = u16::from(*b).saturating_add(carry);
            *b = sum as u8;
            carry = sum >> 8;
        }
    } else if !is_neg && signed && (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0 {
        be_bytes.insert(0, 0);
    }

    if let Some(target_len) = num_bytes {
        let fill_byte = if effective_neg { 0xFF } else { 0x00 };
        if be_bytes.len() < target_len {
            let pad = target_len.saturating_sub(be_bytes.len());
            let mut out = alloc::vec![fill_byte; pad];
            out.extend_from_slice(&be_bytes);
            be_bytes = out;
        } else if be_bytes.len() > target_len {
            let drop = be_bytes.len().saturating_sub(target_len);
            let dropped = be_bytes.get(..drop).unwrap_or(&[]);
            let kept_msb = be_bytes.get(drop).copied().unwrap_or(0);
            let fits = if signed && effective_neg {
                dropped.iter().all(|&b| b == 0xFF) && (kept_msb & 0x80) != 0
            } else if signed {
                dropped.iter().all(|&b| b == 0x00) && (kept_msb & 0x80) == 0
            } else {
                dropped.iter().all(|&b| b == 0x00)
            };
            if !fits {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Decimal value '{}' overflows {} bytes",
                        digits,
                        target_len
                    ),
                ));
            }
            be_bytes = be_bytes.get(drop..).unwrap_or(&[]).to_vec();
        }
    }

    if !is_be {
        be_bytes.reverse();
    }
    Ok(be_bytes)
}

/// Scales a fixed-point decimal string `s` by `10^scale` exactly without IEEE
/// floating-point rounding loss.
///
/// Used during unparsing when a physical binary, packed, or zoned decimal
/// format specifies `dfdl:binaryDecimalVirtualPoint = scale`: the logical
/// Infoset value is multiplied by `10^scale` to obtain the unscaled integer
/// digit sequence stored on the wire.
///
/// # Arguments
///
/// * `s` - Fixed-point decimal lexical string (optional whitespace, optional
///   leading `+` or `-`, ASCII digits with optional `.`; no exponent).
/// * `scale` - Power-of-ten exponent (`dfdl:binaryDecimalVirtualPoint`).
///   Positive values shift digits from fraction to integer (padding with `'0'`
///   on the right if needed); negative values divide by `10^|scale|`.
///
/// # Returns
///
/// `Ok((is_negative, digits))` where `digits` is the canonical unsigned integer
/// digit string with leading zeros stripped (or `"0"` when zero), and
/// `is_negative` is `true` only when `s` had a `'-'` sign and the scaled
/// result is non-zero (`-0` canonicalizes to `(false, "0")`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if:
/// - `s` is empty, contains non-ASCII-digit characters, or has no digits.
/// - `scale >= 0` and fractional digits beyond index `scale` are non-zero.
/// - `scale < 0` and any fractional digit is non-zero, or any of the trailing
///   `|scale|` integer digits being divided out is non-zero.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
pub fn scale_decimal_string_exact(
    s: &str,
    scale: i32,
) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    // Strip surrounding whitespace before checking sign and digit grammar.
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Invalid decimal: {}", s),
        ));
    }
    // Separate optional explicit sign from the unsigned magnitude body.
    let (is_neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    // Split at the first decimal point; validate at least one side is non-empty
    // and every byte in both parts is an ASCII digit (rejecting exponents or extra dots).
    let (int_part, frac_part) = body.split_once('.').unwrap_or((body, ""));
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Invalid decimal: {}", s),
        ));
    }

    // Pre-size digit buffer using saturating arithmetic to avoid capacity overflow on large |scale|.
    let mut digits = String::with_capacity(
        int_part
            .len()
            .saturating_add(frac_part.len())
            .saturating_add(scale.unsigned_abs() as usize),
    );
    digits.push_str(int_part);
    if scale >= 0 {
        // Positive or zero scale: shift `scale` digits out of `frac_part`, zero-padding past its end.
        let shift = scale as usize;
        let mut frac_chars = frac_part.chars();
        for _ in 0..shift {
            if let Some(ch) = frac_chars.next() {
                digits.push(ch);
            } else {
                digits.push('0');
            }
        }
        // Reject leftover non-zero fractional digits beyond binaryDecimalVirtualPoint.
        if frac_chars.any(|c| c != '0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' has fractional digits beyond binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
    } else {
        // Negative scale divides by 10^|scale|: any non-zero fractional digit cannot be represented.
        if frac_part.bytes().any(|b| b != b'0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' has fractional digits incompatible with negative binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
        // Verify that all trailing integer digits discarded by dividing by 10^|scale| are zero.
        let drop_cnt = scale.unsigned_abs() as usize;
        let keep = int_part.len().saturating_sub(drop_cnt);
        let dropped = int_part.get(keep..).unwrap_or(int_part);
        if dropped.bytes().any(|b| b != b'0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' loses non-zero integer digits under negative binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
        // Discard the verified-zero trailing digits from the integer buffer.
        digits.truncate(keep);
    }

    // Strip leading zeros and collapse an all-zero result to canonical positive "0".
    let norm = digits.trim_start_matches('0');
    let out = if norm.is_empty() {
        String::from("0")
    } else {
        String::from(norm)
    };
    Ok((is_neg && out != "0", out))
}

/// Splits an arbitrary-precision fixed-point decimal string (without exponent)
/// into normalized `(is_negative, trimmed_int_digits, trimmed_frac_digits)`.
///
/// Performs zero heap allocations by returning slices directly into `s`.
/// Leading `'0'` characters are stripped from the integer slice and trailing
/// `'0'` characters are stripped from the fractional slice so that both slices
/// are empty if and only if the value is zero.
///
/// # Arguments
///
/// * `s` - Input decimal string (optional whitespace, optional `+`/`-`,
///   ASCII digits with optional `.`).
///
/// # Returns
///
/// `Some((is_negative, int_digits, frac_digits))` on valid fixed-point syntax,
/// where `is_negative` is forced to `false` when both `int_digits` and
/// `frac_digits` are empty (canonicalizing `-0` / `-0.0`). Returns `None` if
/// `s` has no digits or contains non-digit characters (such as `e`/`E`).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn parse_decimal_parts(s: &str) -> Option<(bool, &str, &str)> {
    // Trim whitespace and extract optional leading sign.
    let t = s.trim();
    let (neg, unsigned) = if let Some(rest) = t.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = t.strip_prefix('+') {
        (false, rest)
    } else {
        (false, t)
    };
    // Split at optional decimal point and reject empty/non-ASCII-digit inputs.
    let (int_raw, frac_raw) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (int_raw.is_empty() && frac_raw.is_empty())
        || !int_raw.bytes().all(|b| b.is_ascii_digit())
        || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // Canonicalize integer (strip leading zeros) and fraction (strip trailing zeros).
    let int_trim = int_raw.trim_start_matches('0');
    let frac_trim = frac_raw.trim_end_matches('0');
    // Force `-0` / `-0.0` to non-negative so zero compares equal regardless of sign.
    Some((
        neg && (!int_trim.is_empty() || !frac_trim.is_empty()),
        int_trim,
        frac_trim,
    ))
}

/// Compares two arbitrary-precision base-10 decimal strings (without exponent)
/// mathematically without IEEE 754 floating-point precision loss.
///
/// Delegates structural normalization to `parse_decimal_parts`, then compares
/// signs followed by unsigned integer length, integer digits, and fractional
/// digits. Because leading integer zeros and trailing fractional zeros are
/// stripped, standard byte-wise lexicographic comparison on equal-length
/// integers and arbitrary-length fractions matches exact numerical order.
///
/// # Arguments
///
/// * `left` - Left-hand fixed-point decimal string.
/// * `right` - Right-hand fixed-point decimal string.
///
/// # Returns
///
/// `Some(core::cmp::Ordering)` if both strings are valid fixed-point decimals,
/// or `None` if either operand fails `parse_decimal_parts`.
///
/// # Normative References
///
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn cmp_decimal_str_arbitrary(left: &str, right: &str) -> Option<core::cmp::Ordering> {
    // Parse and zero-canonicalize both operands; bail out if either is non-decimal.
    let (l_neg, l_int, l_frac) = parse_decimal_parts(left)?;
    let (r_neg, r_int, r_frac) = parse_decimal_parts(right)?;
    // Differing signs immediately determine order (`-0` was already normalized to false).
    if l_neg != r_neg {
        return Some(if l_neg {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Greater
        });
    }
    // Compare unsigned magnitudes: integer digit count, then integer digits, then fractional digits.
    let mag_ord = l_int
        .len()
        .cmp(&r_int.len())
        .then_with(|| l_int.cmp(r_int))
        .then_with(|| l_frac.cmp(r_frac));
    // Negative numbers reverse the magnitude ordering.
    Some(if l_neg { mag_ord.reverse() } else { mag_ord })
}

/// Parses a canonical non-negative integral decimal string (for example
/// `"42"`, `"+42"`, `"42.0"`, or `".0"`) into `usize`.
///
/// Used when DFDL lengths, occurs counts, or XPath numeric results are
/// represented as `xs:decimal` strings (such as `"5.0"`) that must be checked
/// for exact integrality and non-negativity before indexing or sizing.
///
/// # Arguments
///
/// * `s` - Decimal string (optional whitespace, optional `'+'`, ASCII digits,
///   and optional `'.'` followed exclusively by `'0'` digits).
///
/// # Returns
///
/// `Some(value)` when `s` represents a non-negative integer within `usize`
/// range (including `"-0"` and `"-0.0"`), or `None` for negative non-zero inputs,
/// empty strings, non-zero fractional digits, non-digit characters, or `usize` overflow.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression Language
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2 §3.3.20](https://www.w3.org/TR/xmlschema-2/#nonNegativeInteger)
#[must_use]
pub fn parse_non_neg_integral_decimal(s: &str) -> Option<usize> {
    let trimmed = s.trim();
    let (is_neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    if unsigned.is_empty() {
        return None;
    }
    let val = if let Some((int_part, frac_part)) = unsigned.split_once('.') {
        // Reject bare "." or any non-zero digit after the decimal point.
        if (int_part.is_empty() && frac_part.is_empty()) || !frac_part.bytes().all(|b| b == b'0') {
            return None;
        }
        // Treat ".0" / ".00" (empty integer part with zero fraction) as 0.
        if int_part.is_empty() {
            0
        } else {
            int_part.parse::<usize>().ok()?
        }
    } else {
        // Integer-only representation: delegate ASCII digit validation and bounds check to usize::parse.
        unsigned.parse::<usize>().ok()?
    };
    // Negative sign is valid only for zero ("-0", "-0.0") per XSD 1.0 xs:nonNegativeInteger.
    if is_neg && val != 0 {
        None
    } else {
        Some(val)
    }
}

/// Converts an unsigned big-endian byte slice of arbitrary width into a base-10 decimal string.
///
/// Packs bytes into base-2^32 limbs and repeatedly divides by 10^9 to emit decimal chunks
/// without overflowing fixed-width integer primitives (`u128`). Leading zero bytes are skipped;
/// empty or all-zero slices return `"0"`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn bytes_to_decimal_string(bytes: &[u8]) -> String {
    // Skip leading zero bytes to minimize the number of 32-bit limbs processed.
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let sig_bytes = bytes.get(start..).unwrap_or(&[]);
    if sig_bytes.is_empty() {
        return String::from("0");
    }

    // Pack big-endian bytes into base-2^32 limbs stored in little-endian limb order.
    let mut limbs: Vec<u32> = Vec::new();
    let mut rem_bytes = sig_bytes;
    while !rem_bytes.is_empty() {
        let chunk_len = rem_bytes.len().min(4);
        let split_idx = rem_bytes.len().saturating_sub(chunk_len);
        let mut limb = 0u32;
        if let Some(chunk) = rem_bytes.get(split_idx..) {
            for &b in chunk {
                limb = (limb << 8) | (b as u32);
            }
        }
        limbs.push(limb);
        rem_bytes = rem_bytes.get(..split_idx).unwrap_or(&[]);
    }

    // Repeatedly divide the multi-limb integer by 10^9 to yield decimal chunks (LSD first).
    let mut dec_chunks: Vec<u32> = Vec::new();
    while !limbs.is_empty() {
        let mut rem = 0u64;
        for limb in limbs.iter_mut().rev() {
            let cur = (rem << 32) | (*limb as u64);
            *limb = (cur / 1_000_000_000) as u32;
            rem = cur % 1_000_000_000;
        }
        dec_chunks.push(rem as u32);
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
    }

    // Format the most-significant chunk unpadded, then zero-pad all lower chunks to 9 digits.
    let mut s = String::new();
    if let Some(&highest) = dec_chunks.last() {
        s.push_str(&alloc::format!("{}", highest));
    }
    for &chunk in dec_chunks.iter().rev().skip(1) {
        s.push_str(&alloc::format!("{:09}", chunk));
    }
    if s.is_empty() {
        String::from("0")
    } else {
        s
    }
}

/// Applies a `dfdl:binaryDecimalVirtualPoint` scale exponent to an arbitrary-precision
/// integer digit string.
///
/// Computes `val * 10^(-scale)` purely by string manipulation:
/// - `scale > 0`: shifts the decimal point `scale` places left.
/// - `scale < 0`: appends `|scale|` trailing zeros.
/// - `scale == 0`: preserves the normalized integer string without a fractional part.
/// - Zero magnitudes normalize without `"-"` (`"0"` for `scale <= 0`, `"0." + "0"*scale` for `scale > 0`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `|scale|` exceeds `MAX_VIRTUAL_DECIMAL_SCALE`
/// or if fallible string allocation fails (`AUD-M07`).
///
/// # Normative References
///
/// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
pub fn format_virtual_decimal_str(
    val_str: &str,
    scale: i32,
) -> dfdl_types::error::DFDLResult<String> {
    // Bound zero padding so extreme `binaryDecimalVirtualPoint` values cannot OOM (`AUD-M07`).
    const MAX_VIRTUAL_DECIMAL_SCALE: usize = 1_048_576;
    let abs_scale = scale.unsigned_abs() as usize;
    if abs_scale > MAX_VIRTUAL_DECIMAL_SCALE {
        return Err(dfdl_types::error::DFDLError::new_static(
            dfdl_types::error::DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: binaryDecimalVirtualPoint magnitude exceeds maximum supported scale",
        ));
    }
    let try_alloc_string = |cap: usize| -> dfdl_types::error::DFDLResult<String> {
        let mut out = String::new();
        out.try_reserve_exact(cap).map_err(|_| {
            dfdl_types::error::DFDLError::new_static(
                dfdl_types::error::DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Memory allocation failed formatting virtual decimal",
            )
        })?;
        Ok(out)
    };
    let is_neg = val_str.starts_with('-');
    let raw_digits = val_str.strip_prefix('-').unwrap_or(val_str);
    let stripped = raw_digits.trim_start_matches('0');
    let digits = if stripped.is_empty() { "0" } else { stripped };
    if digits == "0" {
        if scale <= 0 {
            return Ok(String::from("0"));
        }
        let mut out = try_alloc_string(abs_scale.saturating_add(2))?;
        out.push_str("0.");
        out.extend(core::iter::repeat_n('0', abs_scale));
        return Ok(out);
    }
    if scale == 0 {
        let mut out = try_alloc_string(digits.len().saturating_add(usize::from(is_neg)))?;
        if is_neg {
            out.push('-');
        }
        out.push_str(digits);
        return Ok(out);
    }
    if scale < 0 {
        let cap = digits
            .len()
            .checked_add(abs_scale)
            .and_then(|n| n.checked_add(usize::from(is_neg)))
            .ok_or_else(|| {
                dfdl_types::error::DFDLError::new_static(
                    dfdl_types::error::DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: Virtual decimal length overflow",
                )
            })?;
        let mut out = try_alloc_string(cap)?;
        if is_neg {
            out.push('-');
        }
        out.push_str(digits);
        out.extend(core::iter::repeat_n('0', abs_scale));
        return Ok(out);
    }
    let sign_len = usize::from(is_neg);
    if digits.len() <= abs_scale {
        let cap = abs_scale
            .checked_add(2)
            .and_then(|n| n.checked_add(sign_len))
            .ok_or_else(|| {
                dfdl_types::error::DFDLError::new_static(
                    dfdl_types::error::DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: Virtual decimal length overflow",
                )
            })?;
        let mut out = try_alloc_string(cap)?;
        if is_neg {
            out.push('-');
        }
        out.push_str("0.");
        out.extend(core::iter::repeat_n(
            '0',
            abs_scale.saturating_sub(digits.len()),
        ));
        out.push_str(digits);
        Ok(out)
    } else {
        let split_pos = digits.len().saturating_sub(abs_scale);
        let head = digits.get(..split_pos).unwrap_or("");
        let tail = digits.get(split_pos..).unwrap_or("");
        let cap = digits
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_add(sign_len))
            .ok_or_else(|| {
                dfdl_types::error::DFDLError::new_static(
                    dfdl_types::error::DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: Virtual decimal length overflow",
                )
            })?;
        let mut out = try_alloc_string(cap)?;
        if is_neg {
            out.push('-');
        }
        out.push_str(head);
        out.push('.');
        out.push_str(tail);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `-0` and `-00` encode to all-zero two's-complement bytes and are accepted unsigned.
    #[test]
    fn test_negative_zero_twos_complement_and_non_neg_decimal() {
        assert_eq!(
            decimal_digits_to_twos_complement_bytes(true, "0", Some(4), true, true),
            Ok(alloc::vec![0x00, 0x00, 0x00, 0x00])
        );
        assert_eq!(
            decimal_digits_to_twos_complement_bytes(true, "00", Some(4), false, true),
            Ok(alloc::vec![0x00, 0x00, 0x00, 0x00])
        );
        assert_eq!(
            decimal_digits_to_twos_complement_bytes(true, "1", Some(4), true, true),
            Ok(alloc::vec![0xFF, 0xFF, 0xFF, 0xFF])
        );
        assert_eq!(parse_non_neg_integral_decimal("-0"), Some(0));
        assert_eq!(parse_non_neg_integral_decimal("-0.0"), Some(0));
        assert_eq!(parse_non_neg_integral_decimal("-00.00"), Some(0));
        assert_eq!(parse_non_neg_integral_decimal("-1"), None);
    }

    #[test]
    fn test_bytes_to_decimal_string_and_virtual_decimal() {
        assert_eq!(bytes_to_decimal_string(&[]), "0");
        assert_eq!(bytes_to_decimal_string(&[0, 0, 0]), "0");
        // 2^128 = 340282366920938463463374607431768211456
        let mut two_128 = [0u8; 17];
        two_128[0] = 1;
        assert_eq!(
            bytes_to_decimal_string(&two_128),
            "340282366920938463463374607431768211456"
        );
        assert_eq!(format_virtual_decimal_str("12345", 2), Ok(String::from("123.45")));
        assert_eq!(format_virtual_decimal_str("-42", 4), Ok(String::from("-0.0042")));
        assert_eq!(format_virtual_decimal_str("42", -3), Ok(String::from("42000")));
        assert_eq!(format_virtual_decimal_str("-000", 2), Ok(String::from("0.00")));
        assert_eq!(format_virtual_decimal_str("-000", 0), Ok(String::from("0")));
        assert_eq!(format_virtual_decimal_str("007", 0), Ok(String::from("7")));
        assert_eq!(
            format_virtual_decimal_str("12", i32::MAX).err().map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
        );
        assert_eq!(
            format_virtual_decimal_str("12", i32::MIN).err().map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
        );
    }
}
