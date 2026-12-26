//! Binary and decimal codecs shared across `dfdl-core`.
//!
//! This module groups low-level physical representation codecs used by both the
//! parser and unparser when converting between wire encodings and Infoset values.
//!
//! Normative reference: [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170).

/// Arbitrary-precision decimal string scaling, structural decomposition, and comparison helpers.
pub mod decimal;
/// IBM System/390 hexadecimal floating-point (HFP) 32-bit and 64-bit codecs.
pub mod ibm390;
/// IBM/mainframe packed decimal, BCD, and zoned decimal nibble/digit codecs.
pub mod packed;

/// Decodes a raw binary integer value as an `xs:boolean` per DFDL 1.0 §13.10.
///
/// Reorders bytes according to `int_byte_order` and compares against optional
/// `binaryBooleanTrueRep` / `binaryBooleanFalseRep` values. When neither rep is
/// configured, non-zero evaluates to `true`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (`ParseKind::ConversionFailed`) when both reps are
/// specified and the wire integer matches neither.
#[inline]
pub fn decode_binary_boolean_bits(
    raw_u64: u64,
    bits: usize,
    int_byte_order: crate::io::ByteOrder,
    true_rep: Option<u64>,
    false_rep: Option<u64>,
) -> dfdl_types::error::DFDLResult<bool> {
    let ordered = crate::io::byte_order::order_integer_bytes(raw_u64, bits, int_byte_order);
    match (true_rep, false_rep) {
        (Some(t), Some(f)) => {
            if ordered == t {
                Ok(true)
            } else if ordered == f {
                Ok(false)
            } else {
                Err(dfdl_types::error::DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!(
                        "Parse Error: Unable to parse xs:boolean: Binary boolean value {} matches neither binaryBooleanTrueRep ({}) nor binaryBooleanFalseRep ({})",
                        ordered, t, f
                    ),
                ))
            }
        }
        (Some(t), None) => Ok(ordered == t),
        (None, Some(f)) => Ok(ordered != f),
        (None, None) => Ok(ordered != 0),
    }
}
