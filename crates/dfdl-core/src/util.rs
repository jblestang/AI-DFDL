//! Panic-free utilities and re-exported DFDL codec/infoset helpers.
//!
//! Pure panic-free primitives live in `dfdl_types::util` and are re-exported here.

pub use dfdl_types::util::*;

/// Process-wide deterministic `pest` recursion/call ceiling (`AUD-10`).
pub const DEFAULT_PEST_CALL_LIMIT: usize = 100_000;

/// One-time guard preventing repeated writes to `pest`'s process-global `AtomicUsize` limit.
static PEST_LIMIT_INITIALIZED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Initializes `pest`'s global call limit at most once to [`DEFAULT_PEST_CALL_LIMIT`] so
/// concurrent schema compilations never race overwriting a global atomic (`AUD-10`).
#[inline]
pub fn init_pest_call_limit() {
    if !PEST_LIMIT_INITIALIZED.swap(true, core::sync::atomic::Ordering::AcqRel) {
        pest::set_call_limit(core::num::NonZeroUsize::new(DEFAULT_PEST_CALL_LIMIT));
    }
}

/// Re-export exact arbitrary-precision decimal string scaling for `dfdl:binaryDecimalVirtualPoint` (§13.7.1).
pub use crate::codec::decimal::scale_decimal_string_exact;
/// Internal arbitrary-precision decimal comparison and non-negative integral parsing helpers.
#[doc(hidden)]
pub use crate::codec::decimal::{cmp_decimal_str_arbitrary, parse_non_neg_integral_decimal};
/// Re-export IBM System/390 hexadecimal floating-point (`ibm390`) codecs (§13.8).
pub use crate::codec::ibm390::{
    decode_ibm390_f32, decode_ibm390_f64, encode_ibm390_f32, encode_ibm390_f64,
};
/// Re-export Comp-3 packed decimal, BCD, and IBM 4690 packed binary-number codecs (§13.7.1).
pub use crate::codec::packed::{
    decode_ibm4690_packed, decode_ibm4690_packed_str, decode_packed_decimal,
    decode_packed_decimal_checked, decode_packed_decimal_checked_parsed,
    decode_packed_decimal_with_parsed_signs, decode_packed_decimal_with_signs, encode_bcd,
    encode_bcd_digits, encode_ibm4690_packed, encode_ibm4690_packed_digits, encode_packed_decimal,
    encode_packed_decimal_with_parsed_signs, encode_packed_decimal_with_signs,
    parse_packed_sign_codes, validate_packed_sign_nibble, validate_packed_sign_nibble_parsed,
};
/// Re-export arbitrary-width (`1..=64` bit) integer byte-order swapping helpers (§13.7.1.4).
pub use crate::io::byte_order::{order_integer_bytes, order_integer_bytes_unparse};
/// Re-export XML 1.0 Private Use Area (PUA) control-character remapping functions (§22).
pub use dfdl_infoset::pua::{
    remap_pua_to_raw_chars, remap_pua_to_raw_chars_legacy, remap_raw_chars_to_pua,
    try_remap_pua_to_raw_chars, try_remap_pua_to_raw_chars_legacy, try_remap_raw_chars_to_pua,
};
/// Internal DFDL §13.7 binary number signedness, virtual point, and type classification helpers.
#[doc(hidden)]
pub use dfdl_infoset::value::{
    effective_binary_signed, effective_virtual_point, is_binary_number_type,
};

/// Decodes a binary `xs:boolean` from raw bits against pre-validated `true_rep` and `false_rep`.
///
/// Applies `dfdl:byteOrder` reordering first via `order_integer_bytes`, then compares the
/// unsigned integer value against the four combinations of `(true_rep, false_rep)`:
/// - Both specified: must equal `true_rep` or `false_rep`, otherwise raises a Parse Error.
/// - Only `true_rep`: `true` iff equal to `true_rep`.
/// - Only `false_rep`: `true` iff not equal to `false_rep`.
/// - Neither specified: `true` iff non-zero (`ordered != 0`).
///
/// # Arguments
///
/// - `raw_u64`: Raw bit pattern read from `BitReader::read_bits(bits)`.
/// - `bits`: Field width in bits (`1..=64`).
/// - `int_byte_order`: Effective byte order normalized via `effective_int_byte_order_parse`.
/// - `true_rep`: Optional validated `dfdl:binaryBooleanTrueRep` value.
/// - `false_rep`: Optional validated `dfdl:binaryBooleanFalseRep` value.
///
/// # Returns
///
/// Decoded `bool` value on match.
///
/// # Errors
///
/// Returns `crate::error::DFDLErrorKind::Parse` when both `true_rep` and `false_rep` are specified and the
/// wire integer matches neither.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean Properties)
#[inline]
pub fn decode_binary_boolean_bits(
    raw_u64: u64,
    bits: usize,
    int_byte_order: crate::io::ByteOrder,
    true_rep: Option<u64>,
    false_rep: Option<u64>,
) -> crate::error::DFDLResult<bool> {
    // Reorder multi-byte binary boolean values according to effective byte order.
    let ordered = order_integer_bytes(raw_u64, bits, int_byte_order);
    match (true_rep, false_rep) {
        // Both reps configured: require exact match against one of the two values.
        (Some(t), Some(f)) => {
            if ordered == t {
                Ok(true)
            } else if ordered == f {
                Ok(false)
            } else {
                Err(crate::error::DFDLError::new(
                    crate::error::DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse xs:boolean: Binary boolean value {} matches neither binaryBooleanTrueRep ({}) nor binaryBooleanFalseRep ({})",
                        ordered, t, f
                    ),
                ))
            }
        }
        // Only true_rep configured: any other bit pattern evaluates to false.
        (Some(t), None) => Ok(ordered == t),
        // Only false_rep configured: any other bit pattern evaluates to true.
        (None, Some(f)) => Ok(ordered != f),
        // Neither rep configured: standard C-style non-zero truthiness.
        (None, None) => Ok(ordered != 0),
    }
}

/// Unit test suite for panic-free utilities, stack formatters, and re-exported DFDL codecs.
///
/// Covers bounds-checked slicing, fallible vector growth, checked arithmetic, packed/BCD/IBM4690
/// decimal roundtrips, byte-order swapping, PUA XML remapping, and sign-code validation policies.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Verifies Comp-3 packed decimal encoding and decoding roundtrips, sign nibbles, and digit validation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Packed decimal representation and sign codes
    #[test]
    fn test_packed_decimal_codecs_roundtrip() {
        // Positive packed decimal: +12345 -> [0x12, 0x34, 0x5C]
        let pos_encoded = encode_packed_decimal(12345);
        assert_eq!(pos_encoded, vec![0x12, 0x34, 0x5C]);
        let pos_decoded = decode_packed_decimal(&pos_encoded).unwrap();
        assert_eq!(pos_decoded, 12345);

        // Negative packed decimal: -12345 -> [0x12, 0x34, 0x5D]
        let neg_encoded = encode_packed_decimal(-12345);
        assert_eq!(neg_encoded, vec![0x12, 0x34, 0x5D]);
        let neg_decoded = decode_packed_decimal(&neg_encoded).unwrap();
        assert_eq!(neg_decoded, -12345);

        // Zero packed decimal: 0 -> [0x0C]
        let zero_encoded = encode_packed_decimal(0);
        assert_eq!(zero_encoded, vec![0x0C]);
        assert_eq!(decode_packed_decimal(&zero_encoded).unwrap(), 0);

        // Even number of digits (e.g. 1234): padded with leading zero -> [0x01, 0x23, 0x4C]
        let even_encoded = encode_packed_decimal(1234);
        assert_eq!(even_encoded, vec![0x01, 0x23, 0x4C]);
        assert_eq!(decode_packed_decimal(&even_encoded).unwrap(), 1234);

        // Unsigned alternative sign nibble 0x0F
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5F]).unwrap(), 12345);

        // Negative alternative sign nibble 0x0B
        assert_eq!(decode_packed_decimal(&[0x12, 0x34, 0x5B]).unwrap(), -12345);

        // Invalid BCD digit in data byte (0x1A) returns error
        assert!(decode_packed_decimal(&[0x1A, 0x34, 0x5C]).is_err());
    }

    /// Verifies IBM 4690 packed decimal decoding and encoding with `0xD` sign and `0xF` padding nibbles.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryNumberRep="ibm4690Packed"`
    #[test]
    fn test_ibm4690_packed_codecs_roundtrip() {
        // Negative IBM 4690 packed decimal: D123 -> -123
        let neg_bytes = [0xD1, 0x23];
        assert_eq!(decode_ibm4690_packed(&neg_bytes).unwrap(), -123);

        // Positive even-digit: 1234 -> 1234
        let pos_even = [0x12, 0x34];
        assert_eq!(decode_ibm4690_packed(&pos_even).unwrap(), 1234);

        // Positive odd-digit with 0xF padding: F123 -> 123
        let pos_odd = [0xF1, 0x23];
        assert_eq!(decode_ibm4690_packed(&pos_odd).unwrap(), 123);

        // Roundtrip encoding
        let enc_neg = encode_ibm4690_packed(-123);
        assert_eq!(decode_ibm4690_packed(&enc_neg).unwrap(), -123);
        let enc_pos = encode_ibm4690_packed(1234);
        assert_eq!(decode_ibm4690_packed(&enc_pos).unwrap(), 1234);
    }

    /// Verifies unsigned BCD encoding, leading-zero byte padding, and `min_bytes` overflow detection.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryNumberRep="bcd"`
    #[test]
    fn test_encode_bcd() {
        // Single digit (odd count) -> prepends leading 0 -> [0x03]
        assert_eq!(encode_bcd(3, None).unwrap(), vec![0x03]);
        // 3 digits (odd count) -> prepends leading 0 -> [0x01, 0x23]
        assert_eq!(encode_bcd(123, None).unwrap(), vec![0x01, 0x23]);
        // 2 digits (even count) -> [0x12]
        assert_eq!(encode_bcd(12, None).unwrap(), vec![0x12]);
        // With min_bytes padding: 11 with min_bytes=4 -> [0x00, 0x00, 0x00, 0x11]
        assert_eq!(
            encode_bcd(11, Some(4)).unwrap(),
            vec![0x00, 0x00, 0x00, 0x11]
        );
        // Exceeding min_bytes returns error
        assert!(encode_bcd(12345, Some(2)).is_err());
    }

    /// Verifies custom `dfdl:binaryPackedSignCodes` acceptance and rejection during packed decimal decoding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryPackedSignCodes`
    #[test]
    fn test_decode_packed_decimal_with_custom_signs() {
        // With explicit sign codes "C D F C":
        // 0x12, 0x3C is positive 123
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D F C")).unwrap(),
            123
        );
        // 0x12, 0x3D is negative -123
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x12, 0x3D], Some("C D F C")).unwrap(),
            -123
        );
        // 0x12, 0x3B with "C D F C" should fail because 'B' is not an allowed sign code
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3B], Some("C D F C")).is_err());
    }

    /// Verifies standard conforming integer byte reordering across all valid byte widths (`1..=8`)
    /// under both `BigEndian` and `LittleEndian` according to DFDL v1.0 §13.7.1.4.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte order semantics
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Binary integer byte-order reordering
    #[test]
    fn test_order_integer_bytes() {
        use crate::io::ByteOrder;

        // BigEndian should always leave the raw bit pattern intact regardless of bit length
        assert_eq!(
            order_integer_bytes(0x1234, 16, ByteOrder::BigEndian),
            0x1234
        );
        assert_eq!(
            order_integer_bytes(0x123456, 24, ByteOrder::BigEndian),
            0x123456
        );

        // Sub-byte or single byte values remain unchanged under LittleEndian
        assert_eq!(order_integer_bytes(0x05, 4, ByteOrder::LittleEndian), 0x05);
        assert_eq!(order_integer_bytes(0x7F, 8, ByteOrder::LittleEndian), 0x7F);

        // 16-bit (2-byte) reversal: 0x1234 -> 0x3412
        assert_eq!(
            order_integer_bytes(0x1234, 16, ByteOrder::LittleEndian),
            0x3412
        );
        // Round-trip property: applying reversal twice returns original value
        assert_eq!(
            order_integer_bytes(
                order_integer_bytes(0x1234, 16, ByteOrder::LittleEndian),
                16,
                ByteOrder::LittleEndian
            ),
            0x1234
        );

        // 24-bit (3-byte) reversal: 0x123456 -> 0x563412
        assert_eq!(
            order_integer_bytes(0x123456, 24, ByteOrder::LittleEndian),
            0x563412
        );

        // 32-bit (4-byte) reversal: 0x12345678 -> 0x78563412
        assert_eq!(
            order_integer_bytes(0x12345678, 32, ByteOrder::LittleEndian),
            0x78563412
        );

        // 40-bit (5-byte) reversal: 0x123456789A -> 0x9A78563412
        assert_eq!(
            order_integer_bytes(0x123456789A, 40, ByteOrder::LittleEndian),
            0x9A78563412
        );

        // 48-bit (6-byte) reversal: 0x123456789ABC -> 0xBC9A78563412
        assert_eq!(
            order_integer_bytes(0x123456789ABC, 48, ByteOrder::LittleEndian),
            0xBC9A78563412
        );

        // 56-bit (7-byte) reversal: 0x123456789ABCDE -> 0xDEBC9A78563412
        assert_eq!(
            order_integer_bytes(0x123456789ABCDE, 56, ByteOrder::LittleEndian),
            0xDEBC9A78563412
        );

        // 64-bit (8-byte) reversal: 0x123456789ABCDEF0 -> 0xF0DEBC9A78563412
        assert_eq!(
            order_integer_bytes(0x123456789ABCDEF0, 64, ByteOrder::LittleEndian),
            0xF0DEBC9A78563412
        );

        // Non-byte-multiple LittleEndian MSBF integers and unparse inverse roundtrips
        assert_eq!(order_integer_bytes(0x101, 9, ByteOrder::LittleEndian), 384);
        assert_eq!(
            order_integer_bytes_unparse(384, 9, ByteOrder::LittleEndian),
            0x101
        );
        assert_eq!(order_integer_bytes(0x201, 10, ByteOrder::LittleEndian), 384);
        assert_eq!(
            order_integer_bytes_unparse(384, 10, ByteOrder::LittleEndian),
            0x201
        );
    }

    /// Verifies checked arithmetic overflow, `try_extend_from_slice`, decimal error branches,
    /// PUA XML 1.0 remapping edge cases, and `validate_packed_sign_nibble` strict/lax policies.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Packed decimal sign codes and `binaryNumberCheckPolicy`
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — PUA character remapping for XML 1.0 Infosets
    #[test]
    fn test_util_arithmetic_and_codecs_error_branches() {
        // try_extend_from_slice
        let mut v = Vec::new();
        try_extend_from_slice(&mut v, &[1, 2, 3]).unwrap();
        assert_eq!(v, [1, 2, 3]);

        // checked_mul_usize
        assert_eq!(checked_mul_usize(10, 20), Ok(200));
        assert!(checked_mul_usize(usize::MAX, 2).is_err());

        // decode_packed_decimal_with_signs empty bytes
        assert!(decode_packed_decimal_with_signs(&[], None).is_err());

        // decode_packed_decimal invalid high nibble in data byte
        assert!(decode_packed_decimal(&[0xF1, 0x2C]).is_err());

        // decode_packed_decimal invalid low nibble in data byte
        assert!(decode_packed_decimal(&[0x1F, 0x2C]).is_err());

        // decode_packed_decimal invalid high nibble in sign byte
        assert!(decode_packed_decimal(&[0x12, 0xFC]).is_err());

        // decode_packed_decimal invalid sign nibble
        assert!(decode_packed_decimal(&[0x12, 0x31]).is_err());

        // decode_ibm4690_packed empty bytes
        assert!(decode_ibm4690_packed(&[]).is_err());

        // decode_ibm4690_packed pad 0xF after digits
        assert!(decode_ibm4690_packed(&[0x12, 0xF3]).is_err());

        // decode_ibm4690_packed duplicate sign 0xD
        assert!(decode_ibm4690_packed(&[0xD1, 0xD2]).is_err());

        // decode_ibm4690_packed invalid nibble 0xA
        assert!(decode_ibm4690_packed(&[0x1A, 0x23]).is_err());

        // checked_add_usize
        assert_eq!(checked_add_usize(10, 20), Ok(30));
        assert!(checked_add_usize(usize::MAX, 1).is_err());

        // checked_div_usize
        assert_eq!(checked_div_usize(20, 10), Ok(2));
        assert!(checked_div_usize(20, 0).is_err());

        // encode_bcd length overflow
        assert!(encode_bcd(12345, Some(1)).is_err());

        // decode_packed_decimal_with_signs incomplete sign spec rejected per §13.7.1.2
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3C], Some("C D")).is_err());

        // decode_packed_decimal_with_signs invalid custom sign
        assert!(decode_packed_decimal_with_signs(&[0x12, 0x3E], Some("C D F C")).is_err());

        // decode_packed_decimal alternative sign codes (0x0B negative, 0x0A and 0x0E positive)
        assert_eq!(decode_packed_decimal(&[0x12, 0x3B]), Ok(-123));
        assert_eq!(decode_packed_decimal(&[0x12, 0x3A]), Ok(123));
        assert_eq!(decode_packed_decimal(&[0x12, 0x3E]), Ok(123));

        // PUA character remapping roundtrip
        let raw = "\x01\x1Fhello\t\r\n";
        let pua = remap_raw_chars_to_pua(raw);
        let back = remap_pua_to_raw_chars(&pua);
        assert_eq!(back, raw);
        assert_eq!(remap_pua_to_raw_chars("\u{E07F}"), "\u{E07F}");
        assert_eq!(remap_pua_to_raw_chars_legacy("\u{E07F}"), "\x7F");

        // get_slice_checked overflow
        assert!(get_slice_checked(&[1, 2], usize::MAX, 1).is_err());

        // encode_bcd with target_len > bytes.len() (padding zeros)
        let bcd_padded = encode_bcd(42, Some(3)).unwrap();
        assert_eq!(bcd_padded, [0x00, 0x00, 0x42]);

        // encode_ibm4690_packed with odd nibble count (F padding)
        let ibm_pos = encode_ibm4690_packed(42);
        assert_eq!(ibm_pos.len(), 1);
        let ibm_neg = encode_ibm4690_packed(-42);
        assert_eq!(ibm_neg.len(), 2);

        // try_extend_from_slice
        let mut v_ext = Vec::new();
        assert!(try_extend_from_slice(&mut v_ext, &[10, 20, 30]).is_ok());
        assert_eq!(v_ext, [10, 20, 30]);

        // Packed decimal integer overflow
        let huge_packed = [
            0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9C,
        ];
        assert!(decode_packed_decimal(&huge_packed).is_err());

        // IBM 4690 integer overflow
        let mut huge_ibm = alloc::vec![0x0D];
        huge_ibm.extend_from_slice(&[
            0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99,
        ]);
        assert!(decode_ibm4690_packed(&huge_ibm).is_err());

        // Legal XML 1.0 C1 control characters (0x80..=0x9F) remain unmapped; strict inverse preserves literal PUA, while legacy inverse decodes U+E080..=U+E09F.
        let c1_raw = "\u{0080}\u{0085}\u{009F}";
        assert_eq!(remap_raw_chars_to_pua(c1_raw), c1_raw);
        assert_eq!(
            remap_pua_to_raw_chars("\u{E080}\u{E085}\u{E09F}"),
            "\u{E080}\u{E085}\u{E09F}"
        );
        assert_eq!(
            remap_pua_to_raw_chars_legacy("\u{E080}\u{E085}\u{E09F}"),
            c1_raw
        );

        // Verifies zero-padding branch in encode_bcd when target length exceeds byte length.
        let pad_bcd = encode_bcd(42, Some(4)).unwrap();
        assert_eq!(pad_bcd, [0x00, 0x00, 0x00, 0x42]);

        // Verifies encode_bcd when target length matches encoded byte length exactly.
        let exact_bcd = encode_bcd(42, Some(1)).unwrap();
        assert_eq!(exact_bcd, [0x42]);

        // Verifies checked_div_usize error on division by zero.
        assert!(checked_div_usize(42, 0).is_err());

        // Verifies legacy PUA codepoint 0xE07F mapping back to ASCII DEL character (0x7F).
        assert_eq!(remap_pua_to_raw_chars_legacy("\u{E07F}"), "\x7F");

        // Verifies standard ASCII characters pass through unchanged in PUA remapping.
        assert_eq!(remap_raw_chars_to_pua("Hello, World!"), "Hello, World!");
        assert_eq!(remap_pua_to_raw_chars("Hello, World!"), "Hello, World!");

        // Verifies XML-illegal U+FFFE and U+FFFF round-trip via U+F0FE and U+F0FF.
        assert_eq!(
            remap_raw_chars_to_pua("\u{FFFE}\u{FFFF}"),
            "\u{F0FE}\u{F0FF}"
        );
        assert_eq!(
            remap_pua_to_raw_chars("\u{F0FE}\u{F0FF}"),
            "\u{FFFE}\u{FFFF}"
        );

        // Strict packed sign codes on unsigned zero reject signed `0x0C` (DFDL §13.7.1).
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
            crate::error::DFDLErrorKind::SchemaDefinition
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
    }

    /// Verifies custom zero-sign nibbles (`0` and `E`) are accepted only when the decoded magnitude is zero.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Fourth `dfdl:binaryPackedSignCodes` zero-sign token
    #[test]
    fn test_wave_pu46_packed_zero_sign_codes() {
        // Zero-value packed bytes with matching custom zero-sign nibbles (`0` and `E`) decode to `0`.
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x00], Some("C D F 0")).unwrap(),
            0
        );
        assert_eq!(
            decode_packed_decimal_with_signs(&[0x0E], Some("C D F E")).unwrap(),
            0
        );
        // Non-zero magnitude (`1`) with the zero-only sign nibble `E` must be rejected.
        assert!(decode_packed_decimal_with_signs(&[0x1E], Some("C D F E")).is_err());
    }
}
