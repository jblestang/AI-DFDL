//! Direction-agnostic framing checks shared between parser and unparser.
//!
//! # Architecture Role
//! Centralizes bit-alignment and raw-byte padding invariants enforced symmetrically by
//! both the parser and unparser kernels, preventing parse/unparse drift on framing rules.
//!
//! # Key Invariants
//! - `dfdl:bitOrder` transitions are checked against 0-based stream bit offsets and must
//!   fall on an exact byte boundary (`bit_pos % 8 == 0`).
//! - Raw-byte pad character entities (`%#rXX;`) are only permitted when the effective
//!   encoding's code-unit width (`encoding_unit_bits`) is at most 8 bits.
//! - Successful checks perform zero heap allocations; error paths format contextual
//!   Schema Definition Error diagnostics.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and raw-byte entities)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and framing)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text representation padding properties)

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult, ProcessingKind};

/// Ensures a `dfdl:bitOrder` switch only occurs on a byte boundary.
///
/// DFDL forbids changing `dfdl:bitOrder` mid-byte because bit-significance ordering
/// (`mostSignificantBitFirst` vs. `leastSignificantBitFirst`) governs how bits are packed
/// within each byte. Any misaligned transition is a Runtime Schema Definition Error.
///
/// # Arguments
/// - `bit_pos`: Current 0-based absolute bit position in the input or output bitstream.
///
/// # Returns
/// `Ok(())` when `bit_pos` is byte-aligned (`bit_pos % 8 == 0`).
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` tagged with `ProcessingKind::NotByteAligned`
/// when `bit_pos % 8 != 0`.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
#[inline]
pub fn check_bit_order_byte_boundary(bit_pos: usize) -> DFDLResult<()> {
    // Compute the 0-based intra-byte bit offset (0..=7).
    let rem = bit_pos % 8;
    if rem != 0 {
        // Report 1-based intra-byte bit offset (1..=8) in the SDE diagnostic and attach
        // `NotByteAligned` so callers can distinguish alignment SDEs from general SDEs.
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                rem.saturating_add(1)
            ),
        )
        .with_processing_kind(ProcessingKind::NotByteAligned));
    }
    Ok(())
}

/// Validates that a raw-byte pad character (`%#rXX;`) is not paired with a multi-byte encoding.
///
/// Raw-byte entities specify a single byte (`0x00..=0xFF`), which cannot represent a valid
/// code unit in encodings whose minimum unit exceeds 8 bits (such as UTF-16 or UTF-32).
/// Single-byte and sub-byte encodings (`encoding_unit_bits <= 8`) are accepted.
///
/// # Arguments
/// - `rb`: Raw byte value (`0x00..=0xFF`) decoded from a `%#rXX;` DFDL string literal.
/// - `eff_enc`: Effective `EncodingKind` resolved for the enclosing element or delimiter.
///
/// # Returns
/// `Ok(())` if `encoding_unit_bits(eff_enc) <= 8`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` when `encoding_unit_bits(eff_enc) > 8`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
pub fn check_raw_byte_pad_encoding(
    rb: u8,
    eff_enc: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<()> {
    // Reject encodings whose minimum code unit is wider than one byte (e.g., UTF-16, UTF-32).
    if dfdl_core::encoding::encoding_unit_bits(eff_enc) > 8 {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Raw byte pad character (%#r{:02X};) is not allowed for multi-byte encoding '{}'",
                rb, eff_enc
            ),
        ));
    }
    Ok(())
}

/// Parses a dynamically evaluated `dfdl:byteOrder` string and rejects `bigEndian` under
/// `bitOrder="leastSignificantBitFirst"`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` (Runtime SDE) if the string is not a valid byte
/// order or conflicts with `bit_order`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
pub fn parse_dynamic_byte_order(
    raw: &str,
    bit_order: dfdl_core::io::traits::BitOrder,
) -> DFDLResult<dfdl_core::io::traits::ByteOrder> {
    let parsed_bo = dfdl_core::properties::parse_byte_order(raw)?;
    if bit_order == dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
        && parsed_bo == dfdl_core::io::traits::ByteOrder::BigEndian
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
        ));
    }
    Ok(parsed_bo)
}

/// Parses a dynamically evaluated `dfdl:encoding` name and rejects sub-byte encodings.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` (Runtime SDE) if the encoding is unknown or
/// uses sub-byte code units (which must be specified statically in the schema).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570137)
pub fn parse_dynamic_encoding(raw: &str) -> DFDLResult<dfdl_core::encoding::EncodingKind> {
    let parsed_kind = dfdl_core::encoding::EncodingKind::parse_name(raw).map_err(|_| {
        let msg = alloc::format!("Runtime Schema Definition Error: Unsupported encoding: {}", raw);
        DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
    })?;
    if parsed_kind.is_sub_byte() {
        let msg = alloc::format!(
            "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
            raw
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    Ok(parsed_kind)
}

/// Converts a consumed/encoded prefix bit width into `parent_units` for
/// `dfdl:prefixIncludesPrefixLength="yes"`.
///
/// When `parent_units == Characters` and the parent encoding is variable-width (`UTF-8` or
/// variable `UTF-16`), `exact_chars` is returned directly if available; otherwise `bits` must
/// be an exact multiple of the encoding's nominal character width.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `bits` is not an exact multiple of `8`
/// (`Bytes`) or the nominal character width (`Characters`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
pub fn prefix_bits_to_parent_units(
    bits: usize,
    parent_units: dfdl_sir::types::LengthUnits,
    parent_encoding: &dfdl_core::encoding::EncodingKind,
    utf16_width: dfdl_sir::types::Utf16Width,
    prefix_type_name: &str,
    exact_chars: Option<usize>,
) -> DFDLResult<usize> {
    use dfdl_sir::types::{LengthUnits, Utf16Width};
    match parent_units {
        LengthUnits::Bits => Ok(bits),
        LengthUnits::Bytes => {
            if !bits.is_multiple_of(8) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of 8 bits for dfdl:lengthUnits=\"bytes\" (prefixLengthType '{}')",
                        bits, prefix_type_name
                    ),
                ));
            }
            Ok(bits / 8)
        }
        LengthUnits::Characters => {
            let parent_is_var_chars = parent_encoding.is_variable_width()
                || (parent_encoding.is_utf16() && utf16_width == Utf16Width::Variable);
            if parent_is_var_chars {
                if let Some(ch_count) = exact_chars {
                    return Ok(ch_count);
                }
            }
            let cb = dfdl_core::encoding::encoding_char_width_bits(parent_encoding);
            if cb == 0 || !bits.is_multiple_of(cb) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                        bits, cb, prefix_type_name
                    ),
                ));
            }
            Ok(bits.checked_div(cb).unwrap_or(0))
        }
    }
}

/// Validates XSD `maxInclusive` and `minInclusive` facets on a `prefixLengthType` value.
///
/// Uses `"Parse Error"` for `DFDLErrorKind::Parse` and `"Unparse Error"` for
/// `DFDLErrorKind::Unparse` to preserve exact diagnostic wording.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
pub fn check_prefix_length_facets(
    value: i128,
    desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
    elem_name: &str,
    err_kind: DFDLErrorKind,
) -> DFDLResult<()> {
    let prefix = if err_kind == DFDLErrorKind::Unparse {
        "Unparse Error"
    } else {
        "Parse Error"
    };
    if let Some(max) = desc.max_inclusive {
        if value > i128::from(max) {
            let msg = alloc::format!(
                "{prefix}: failed check {elem_name} ({value}) facet maxInclusive ({max})"
            );
            return Err(DFDLError::new(err_kind, &msg));
        }
    }
    if let Some(min) = desc.min_inclusive {
        if value < i128::from(min) {
            let msg = alloc::format!(
                "{prefix}: failed check {elem_name} ({value}) facet minInclusive ({min})"
            );
            return Err(DFDLError::new(err_kind, &msg));
        }
    }
    Ok(())
}

#[cfg(test)]
mod framing_shared_tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_sir::types::{LengthUnits, Utf16Width};

    #[test]
    fn dynamic_bo_and_encoding_validation() {
        assert_eq!(
            parse_dynamic_byte_order("bigEndian", BitOrder::MostSignificantBitFirst).ok(),
            Some(ByteOrder::BigEndian)
        );
        assert!(parse_dynamic_byte_order("bigEndian", BitOrder::LeastSignificantBitFirst).is_err());
        assert_eq!(
            parse_dynamic_byte_order("littleEndian", BitOrder::LeastSignificantBitFirst).ok(),
            Some(ByteOrder::LittleEndian)
        );
        assert!(parse_dynamic_encoding("UTF-8").is_ok());
        assert!(parse_dynamic_encoding("NO-SUCH-ENC").is_err());
    }

    #[test]
    fn prefix_units_and_facets() {
        assert_eq!(
            prefix_bits_to_parent_units(
                16,
                LengthUnits::Bytes,
                &EncodingKind::Ascii,
                Utf16Width::Fixed,
                "p",
                None
            )
            .ok(),
            Some(2)
        );
        assert!(prefix_bits_to_parent_units(
            12,
            LengthUnits::Bytes,
            &EncodingKind::Ascii,
            Utf16Width::Fixed,
            "p",
            None
        )
        .is_err());
        assert_eq!(
            prefix_bits_to_parent_units(
                24,
                LengthUnits::Characters,
                &EncodingKind::Utf8,
                Utf16Width::Variable,
                "p",
                Some(2)
            )
            .ok(),
            Some(2)
        );
        let desc = dfdl_sir::semantic::PrefixLengthDescriptor {
            min_inclusive: Some(1),
            max_inclusive: Some(10),
            ..dfdl_sir::semantic::PrefixLengthDescriptor::default()
        };
        assert!(check_prefix_length_facets(5, &desc, "f", DFDLErrorKind::Parse).is_ok());
        assert!(check_prefix_length_facets(0, &desc, "f", DFDLErrorKind::Parse).is_err());
        assert!(check_prefix_length_facets(11, &desc, "f", DFDLErrorKind::Unparse).is_err());
    }
}
