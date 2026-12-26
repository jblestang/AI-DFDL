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
/// Internal arbitrary-precision decimal formatting, comparison, and non-negative integral parsing helpers.
#[doc(hidden)]
pub use crate::codec::decimal::{
    bytes_to_decimal_string, cmp_decimal_str_arbitrary, format_virtual_decimal_str,
    parse_non_neg_integral_decimal,
};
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
/// Re-export binary `xs:boolean` bit-pattern decoder (§13.10).
pub use crate::codec::decode_binary_boolean_bits;
/// Re-export arbitrary-width (`1..=64` bit) integer byte-order swapping and aligned decode helpers (§13.7.1.4).
pub use crate::io::byte_order::{
    decode_aligned_raw_u64, order_integer_bytes, order_integer_bytes_unparse,
};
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
