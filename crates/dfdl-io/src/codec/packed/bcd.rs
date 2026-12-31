//! Unsigned Binary Coded Decimal (BCD) encoding (`DFDL 1.0 §13.7.1`).

use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLResult};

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
            return Err(DFDLError::unparse(dfdl_types::UnparseKind::ValueOutOfRange,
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

