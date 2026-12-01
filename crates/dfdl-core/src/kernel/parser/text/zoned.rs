//! Zoned decimal text-number parsing.

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::schema::ir::ResolvedProperties;

pub(super) fn parse_zoned_text_scalar(
    simple_type: DfdlSimpleType,
    val_str: &str,
    pattern_opt: Option<&str>,
    props: &ResolvedProperties,
    is_ebcdic: bool,
) -> DFDLResult<DfdlValue> {
    if matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                simple_type
            ),
        ));
    }
    let zoned_str = crate::kernel::parser::numbers::parse_zoned_number(
        val_str,
        pattern_opt,
        props.text_zoned_sign_style(),
        is_ebcdic,
        props.decimal_signed,
    )
    .map_err(|e| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!(
                "Parse Error: Unable to parse zoned xs:decimal from text '{}': {}",
                val_str, e
            ),
        )
    })?;
    match simple_type {
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(canonicalize_decimal_leading_zeros(
            &zoned_str,
        ))),
        DfdlSimpleType::Int => {
            let v = zoned_str.parse::<i32>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:int", zoned_str),
                )
            })?;
            Ok(DfdlValue::Int(v))
        }
        DfdlSimpleType::Long => {
            let v = zoned_str.parse::<i64>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:long", zoned_str),
                )
            })?;
            Ok(DfdlValue::Long(v))
        }
        DfdlSimpleType::Short => {
            let v = zoned_str.parse::<i16>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:short", zoned_str),
                )
            })?;
            Ok(DfdlValue::Short(v))
        }
        DfdlSimpleType::Byte => {
            let v = zoned_str.parse::<i8>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:byte", zoned_str),
                )
            })?;
            Ok(DfdlValue::Byte(v))
        }
        DfdlSimpleType::UnsignedInt => {
            let v = zoned_str.parse::<u32>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedInt", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedInt(v))
        }
        DfdlSimpleType::UnsignedLong => {
            let v = zoned_str.parse::<u64>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedLong", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedLong(v))
        }
        DfdlSimpleType::UnsignedShort => {
            let v = zoned_str.parse::<u16>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedShort", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedShort(v))
        }
        DfdlSimpleType::UnsignedByte => {
            let v = zoned_str.parse::<u8>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedByte", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedByte(v))
        }
        _ => Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: textNumberRep=\"zoned\" is not supported for {:?}",
                simple_type
            ),
        )),
    }
}

/// Strips redundant leading zeros from the integer part of a zoned decimal string
/// while preserving sign and at least one integer digit (e.g. `"-0000009.99"` -> `"-9.99"`).
fn canonicalize_decimal_leading_zeros(raw: &str) -> alloc::string::String {
    let (neg, unsigned) = if let Some(rest) = raw.strip_prefix('-') {
        (true, rest)
    } else {
        (false, raw)
    };
    let (int_part, frac_suffix) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let trimmed_int = int_part.trim_start_matches('0');
    let canon_int = if trimmed_int.is_empty() { "0" } else { trimmed_int };
    let is_zero = canon_int == "0"
        && frac_suffix.is_none_or(|f| f.chars().all(|c| c == '0'));
    let mut out = alloc::string::String::with_capacity(raw.len());
    if neg && !is_zero {
        out.push('-');
    }
    out.push_str(canon_int);
    if let Some(frac) = frac_suffix {
        out.push('.');
        out.push_str(frac);
    }
    out
}
