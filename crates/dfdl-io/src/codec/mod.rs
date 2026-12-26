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
/// Returns `dfdl_types::error::DFDLErrorKind::Parse` when both `true_rep` and `false_rep` are
/// specified and the wire integer matches neither.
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
) -> dfdl_types::error::DFDLResult<bool> {
    // Reorder multi-byte binary boolean values according to effective byte order.
    let ordered = crate::io::byte_order::order_integer_bytes(raw_u64, bits, int_byte_order);
    match (true_rep, false_rep) {
        // Both reps configured: require exact match against one of the two values.
        (Some(t), Some(f)) => {
            if ordered == t {
                Ok(true)
            } else if ordered == f {
                Ok(false)
            } else {
                Err(dfdl_types::error::DFDLError::new(
                    dfdl_types::error::DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse xs:boolean: Binary boolean value {} matches neither binaryBooleanTrueRep ({}) nor binaryBooleanFalseRep ({})",
                        ordered, t, f
                    ),
                )
                .with_processing_kind(dfdl_types::ProcessingKind::InvalidBooleanLexical))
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
