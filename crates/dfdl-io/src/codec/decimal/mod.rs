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

pub mod radix;
pub mod str_math;

pub use radix::{convert_big_dec_to_radix, decimal_digits_to_twos_complement_bytes};
pub use str_math::{
    cmp_decimal_str_arbitrary, parse_decimal_parts, parse_non_neg_integral_decimal,
    scale_decimal_string_exact,
};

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
}
