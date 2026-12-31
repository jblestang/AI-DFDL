//! Arbitrary-precision decimal radix conversion and two's-complement byte encoding.

use alloc::string::String;
use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLResult};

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
        return Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::ValueOutOfRange,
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
                return Err(DFDLError::unparse(
                    dfdl_types::UnparseKind::ValueOutOfRange,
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

