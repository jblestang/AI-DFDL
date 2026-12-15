//! Zoned decimal text-number parsing.
//!
//! Normative reference: [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167).

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::schema::ir::ResolvedProperties;

pub(super) fn parse_zoned_text_scalar(
    simple_type: DfdlSimpleType,
    val_str: &str,
    pattern_opt: Option<&str>,
    props: &ResolvedProperties,
    eff_enc: &crate::encoding::EncodingKind,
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
    crate::kernel::parser::numbers::validate_zoned_encoding(eff_enc, props.text_zoned_sign_style())?;
    let effective_signed = crate::util::effective_binary_signed(simple_type, props.decimal_signed);
    if !effective_signed
        && props.text_number_check_policy == crate::schema::ir::TextNumberCheckPolicy::Lax
    {
        if let Some(pat) = pattern_opt {
            if !pat.starts_with('+') && !pat.ends_with('+') {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned' when textNumberCheckPolicy='lax'",
                ));
            }
        }
    }
    let is_ebcdic = *eff_enc == crate::encoding::EncodingKind::Ebcdic;
    let zoned_str = crate::kernel::parser::numbers::parse_zoned_number_with_compiled(
        val_str,
        props.compiled_number_pattern(),
        pattern_opt,
        props.text_zoned_sign_style(),
        is_ebcdic,
        effective_signed,
        props.text_number_check_policy,
    )
    .map_err(|e| {
        if e.kind == DFDLErrorKind::SchemaDefinition {
            e
        } else {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Unable to parse zoned xs:decimal from text '{}': {}",
                    val_str, e
                ),
            )
        }
    })?;
    fn parse_zoned_int_slice(raw: &str, simple_type: DfdlSimpleType) -> Result<&str, DFDLError> {
        if let Some((int_part, frac_part)) = raw.split_once('.') {
            if !frac_part.bytes().all(|b| b == b'0') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from zoned value '{}'",
                        simple_type.xsd_name(),
                        raw
                    ),
                ));
            }
            Ok(int_part)
        } else {
            Ok(raw)
        }
    }
    match simple_type {
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(canonicalize_decimal_leading_zeros(
            &zoned_str,
        ))),
        DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
            let dec = canonicalize_decimal_leading_zeros(&zoned_str);
            let int_str = parse_zoned_int_slice(&dec, simple_type)?;
            if simple_type == DfdlSimpleType::NonNegativeInteger && int_str.starts_with('-') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parsed value {} is negative, out of range for type xs:nonNegativeInteger",
                        int_str
                    ),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(int_str)))
        }
        DfdlSimpleType::Int => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i32>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:int", zoned_str),
                )
            })?;
            Ok(DfdlValue::Int(v))
        }
        DfdlSimpleType::Long => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i64>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:long", zoned_str),
                )
            })?;
            Ok(DfdlValue::Long(v))
        }
        DfdlSimpleType::Short => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i16>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:short", zoned_str),
                )
            })?;
            Ok(DfdlValue::Short(v))
        }
        DfdlSimpleType::Byte => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i8>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:byte", zoned_str),
                )
            })?;
            Ok(DfdlValue::Byte(v))
        }
        DfdlSimpleType::UnsignedInt => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u32>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedInt", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedInt(v))
        }
        DfdlSimpleType::UnsignedLong => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u64>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedLong", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedLong(v))
        }
        DfdlSimpleType::UnsignedShort => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u16>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedShort", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedShort(v))
        }
        DfdlSimpleType::UnsignedByte => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u8>().map_err(|_| {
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
