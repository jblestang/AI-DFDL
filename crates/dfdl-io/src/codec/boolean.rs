//! Binary boolean decoding codec (`DFDL 1.0 §13.10`).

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::ByteOrder;

    #[test]
    fn test_decode_binary_boolean_bits_all_modes() {
        // Both reps specified: exact match or ConversionFailed error.
        assert_eq!(
            decode_binary_boolean_bits(1, 8, ByteOrder::BigEndian, Some(1), Some(0)),
            Ok(true)
        );
        assert_eq!(
            decode_binary_boolean_bits(0, 8, ByteOrder::BigEndian, Some(1), Some(0)),
            Ok(false)
        );
        assert!(decode_binary_boolean_bits(2, 8, ByteOrder::BigEndian, Some(1), Some(0)).is_err());

        // Single rep specified.
        assert_eq!(
            decode_binary_boolean_bits(5, 8, ByteOrder::BigEndian, Some(5), None),
            Ok(true)
        );
        assert_eq!(
            decode_binary_boolean_bits(6, 8, ByteOrder::BigEndian, Some(5), None),
            Ok(false)
        );
        assert_eq!(
            decode_binary_boolean_bits(0, 8, ByteOrder::BigEndian, None, Some(0)),
            Ok(false)
        );
        assert_eq!(
            decode_binary_boolean_bits(7, 8, ByteOrder::BigEndian, None, Some(0)),
            Ok(true)
        );

        // Neither rep specified: non-zero is true.
        assert_eq!(
            decode_binary_boolean_bits(0, 8, ByteOrder::BigEndian, None, None),
            Ok(false)
        );
        assert_eq!(
            decode_binary_boolean_bits(3, 8, ByteOrder::BigEndian, None, None),
            Ok(true)
        );

        // LittleEndian 16-bit byte-order reordering: wire 0x0100 -> host 0x0001.
        assert_eq!(
            decode_binary_boolean_bits(0x0100, 16, ByteOrder::LittleEndian, Some(1), Some(0)),
            Ok(true)
        );
    }
}
