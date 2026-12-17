//! Type naming, expression result coercion, and IVC/OVC validation helpers.
//!
//! Normative reference: [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057), [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};

pub(crate) fn dfdl_value_type_name(val: &DfdlValue) -> &'static str {
    match val {
        DfdlValue::String(_) => "String",
        DfdlValue::Int(_) => "Int",
        DfdlValue::Long(_) => "Long",
        DfdlValue::Short(_) => "Short",
        DfdlValue::Byte(_) => "Byte",
        DfdlValue::UnsignedLong(_) => "UnsignedLong",
        DfdlValue::UnsignedInt(_) => "UnsignedInt",
        DfdlValue::UnsignedShort(_) => "UnsignedShort",
        DfdlValue::UnsignedByte(_) => "UnsignedByte",
        DfdlValue::Boolean(_) => "Boolean",
        DfdlValue::Float(_) => "Float",
        DfdlValue::Double(_) => "Double",
        DfdlValue::HexBinary(_) => "HexBinary",
        DfdlValue::DateTime(_) => "DateTime",
        DfdlValue::Date(_) => "Date",
        DfdlValue::Time(_) => "Time",
        DfdlValue::Decimal(_) => "Decimal",
    }
}

pub(crate) fn dfdl_simple_type_name(st: &DfdlSimpleType) -> &'static str {
    match st {
        DfdlSimpleType::String => "String",
        DfdlSimpleType::Int => "Int",
        DfdlSimpleType::Long => "Long",
        DfdlSimpleType::Short => "Short",
        DfdlSimpleType::Byte => "Byte",
        DfdlSimpleType::UnsignedLong => "UnsignedLong",
        DfdlSimpleType::UnsignedInt => "UnsignedInt",
        DfdlSimpleType::UnsignedShort => "UnsignedShort",
        DfdlSimpleType::UnsignedByte => "UnsignedByte",
        DfdlSimpleType::Boolean => "Boolean",
        DfdlSimpleType::Float => "Float",
        DfdlSimpleType::Double => "Double",
        DfdlSimpleType::HexBinary => "HexBinary",
        DfdlSimpleType::DateTime => "DateTime",
        DfdlSimpleType::Date => "Date",
        DfdlSimpleType::Time => "Time",
        DfdlSimpleType::Decimal => "Decimal",
        DfdlSimpleType::Integer => "Integer",
        DfdlSimpleType::NonNegativeInteger => "NonNegativeInteger",
    }
}

pub(crate) fn validate_expression_result_coercion(raw: &DfdlValue, st: &DfdlSimpleType) -> DFDLResult<()> {
    let raw_name = dfdl_value_type_name(raw);
    let target_name = dfdl_simple_type_name(st);
    if raw_name == target_name {
        return Ok(());
    }
    let compatible = matches!(
        (st, raw),
        (
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::Long,
            DfdlValue::Int(_) | DfdlValue::Short(_) | DfdlValue::Byte(_)
        ) | (
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer,
            DfdlValue::Long(_)
        ) | (
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger
                | DfdlSimpleType::UnsignedLong,
            DfdlValue::UnsignedInt(_) | DfdlValue::UnsignedShort(_) | DfdlValue::UnsignedByte(_)
        ) | (
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger,
            DfdlValue::UnsignedLong(_)
        ) | (
            DfdlSimpleType::Int,
            DfdlValue::Short(_) | DfdlValue::Byte(_)
        ) | (DfdlSimpleType::Short, DfdlValue::Byte(_))
            | (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedShort(_) | DfdlValue::UnsignedByte(_))
            | (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedByte(_))
            | (DfdlSimpleType::Double, DfdlValue::Float(_))
    ) || match (st, raw) {
        // `DfdlValue::Decimal` is the backing variant for `xs:decimal`, `xs:integer`,
        // and `xs:nonNegativeInteger`; allow upward/matching integer assignments only.
        (DfdlSimpleType::Integer, DfdlValue::Decimal(s)) => !s.contains('.'),
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Decimal(s)) => {
            !s.contains('.') && !s.starts_with('-')
        }
        _ => false,
    };
    if compatible {
        return Ok(());
    }
    let msg = alloc::format!(
        "Schema Definition Error: The expression result type '{}' must be manually cast to '{}' when allowExpressionResultCoercion is false",
        raw_name, target_name
    );
    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
}

#[inline]
fn out_of_range_parse(msg: &str) -> DFDLError {
    DFDLError::new(DFDLErrorKind::Parse, msg)
        .with_code(crate::error::DFDLErrorCode::ValueOutOfRange)
}

fn parse_hex_binary_str(raw_for_err: &dyn core::fmt::Display, clean: &str) -> DFDLResult<DfdlValue> {
    if clean.len().is_multiple_of(2) && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut bytes = Vec::with_capacity(clean.len() / 2);
        for i in (0..clean.len()).step_by(2) {
            if let (Some(h1), Some(h2)) = (
                clean
                    .as_bytes()
                    .get(i)
                    .and_then(|&b| (b as char).to_digit(16)),
                clean
                    .as_bytes()
                    .get(i.saturating_add(1))
                    .and_then(|&b| (b as char).to_digit(16)),
            ) {
                bytes.push(((h1 << 4) | h2) as u8);
            }
        }
        Ok(DfdlValue::HexBinary(bytes))
    } else {
        Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to xs:hexBinary", raw_for_err),
        ))
    }
}

fn check_positive_integer_facet(
    raw_for_err: &dyn core::fmt::Display,
    is_positive_int: bool,
    is_non_pos: bool,
) -> DFDLResult<()> {
    if is_positive_int && is_non_pos {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to PositiveInteger", raw_for_err),
        ));
    }
    Ok(())
}

fn signedness_mismatch_err(raw_for_err: &dyn core::fmt::Display, st: &DfdlSimpleType) -> DFDLError {
    out_of_range_parse(&alloc::format!(
        "Parsed value {} out of range for {}: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
        raw_for_err,
        st.xsd_name()
    ))
}

fn range_parse_err(raw_for_err: &dyn core::fmt::Display, st: &DfdlSimpleType) -> DFDLError {
    out_of_range_parse(&alloc::format!(
        "Parsed value {} out of range for {}",
        raw_for_err,
        st.xsd_name()
    ))
}

fn cannot_convert_err(raw_for_err: &dyn core::fmt::Display, st: &DfdlSimpleType) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Parse,
        &alloc::format!("Parse Error: Cannot convert '{}' to {}", raw_for_err, st.xsd_name()),
    )
}

fn coerce_ivc_from_primitive_int(
    raw_val: &DfdlValue,
    val_num: i128,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let is_neg = raw_val.is_negative();
    match st {
        DfdlSimpleType::Boolean => match val_num {
            1 => Ok(DfdlValue::Boolean(true)),
            0 => Ok(DfdlValue::Boolean(false)),
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Cannot convert '{}' to xs:boolean", raw_val),
            )),
        },
        DfdlSimpleType::Int => i32::try_from(val_num)
            .map(DfdlValue::Int)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Long => i64::try_from(val_num)
            .map(DfdlValue::Long)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Short => i16::try_from(val_num)
            .map(DfdlValue::Short)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Byte => i8::try_from(val_num)
            .map(DfdlValue::Byte)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if is_neg {
                return Err(signedness_mismatch_err(raw_val, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => u64::try_from(val_num).map(DfdlValue::UnsignedLong),
                DfdlSimpleType::UnsignedInt => u32::try_from(val_num).map(DfdlValue::UnsignedInt),
                DfdlSimpleType::UnsignedShort => {
                    u16::try_from(val_num).map(DfdlValue::UnsignedShort)
                }
                DfdlSimpleType::UnsignedByte => u8::try_from(val_num).map(DfdlValue::UnsignedByte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(raw_val, st))
        }
        DfdlSimpleType::Float => Ok(DfdlValue::Float(val_num as f32)),
        DfdlSimpleType::Double => Ok(DfdlValue::Double(val_num as f64)),
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(alloc::format!("{}", val_num))),
        DfdlSimpleType::Integer => {
            check_positive_integer_facet(&val_num, is_positive_int, val_num <= 0 || is_neg)?;
            Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
        }
        DfdlSimpleType::NonNegativeInteger => {
            if val_num < 0 || is_neg {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", val_num),
                ));
            }
            check_positive_integer_facet(&val_num, is_positive_int, val_num <= 0)?;
            Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
        }
        DfdlSimpleType::String => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
        DfdlSimpleType::HexBinary => {
            let s = alloc::format!("{}", raw_val);
            parse_hex_binary_str(&s, s.trim())
        }
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

fn coerce_ivc_from_decimal_str(
    raw_val: &DfdlValue,
    s: &str,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let clean = s.trim();
    match st {
        DfdlSimpleType::Float => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(range_parse_err(&s, st));
            }
            let v = clean
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| range_parse_err(&s, st))?;
            return Ok(DfdlValue::Float(v));
        }
        DfdlSimpleType::Double => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(range_parse_err(&s, st));
            }
            let v = clean
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| range_parse_err(&s, st))?;
            return Ok(DfdlValue::Double(v));
        }
        DfdlSimpleType::String => return Ok(DfdlValue::String(alloc::string::String::from(s))),
        _ => {}
    }

    if !is_valid_decimal_lexical(clean, false) {
        return Err(cannot_convert_err(&clean, st));
    }
    let canon_dec = canonicalize_decimal_lexical(clean);
    let normalized_trunc =
        canonicalize_integer_lexical(clean.split_once('.').map_or(clean, |(int_p, _)| int_p));
    match st {
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(canon_dec)),
        DfdlSimpleType::Integer => {
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&normalized_trunc),
            )?;
            Ok(DfdlValue::Decimal(normalized_trunc))
        }
        DfdlSimpleType::NonNegativeInteger => {
            if normalized_trunc.starts_with('-') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                ));
            }
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&normalized_trunc),
            )?;
            Ok(DfdlValue::Decimal(normalized_trunc))
        }
        DfdlSimpleType::Int => normalized_trunc
            .parse::<i32>()
            .map(DfdlValue::Int)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Long => normalized_trunc
            .parse::<i64>()
            .map(DfdlValue::Long)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Short => normalized_trunc
            .parse::<i16>()
            .map(DfdlValue::Short)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Byte => normalized_trunc
            .parse::<i8>()
            .map(DfdlValue::Byte)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if normalized_trunc.starts_with('-') {
                return Err(signedness_mismatch_err(&clean, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => {
                    normalized_trunc.parse::<u64>().map(DfdlValue::UnsignedLong)
                }
                DfdlSimpleType::UnsignedInt => {
                    normalized_trunc.parse::<u32>().map(DfdlValue::UnsignedInt)
                }
                DfdlSimpleType::UnsignedShort => {
                    normalized_trunc.parse::<u16>().map(DfdlValue::UnsignedShort)
                }
                DfdlSimpleType::UnsignedByte => {
                    normalized_trunc.parse::<u8>().map(DfdlValue::UnsignedByte)
                }
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

fn coerce_ivc_from_string(
    raw_val: &DfdlValue,
    s: &str,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let clean = s.trim();
    let clean_int = clean.strip_prefix('+').unwrap_or(clean);
    match st {
        DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::Short
        | DfdlSimpleType::Byte => {
            if !is_valid_integer_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            match st {
                DfdlSimpleType::Int => clean_int.parse::<i32>().map(DfdlValue::Int),
                DfdlSimpleType::Long => clean_int.parse::<i64>().map(DfdlValue::Long),
                DfdlSimpleType::Short => clean_int.parse::<i16>().map(DfdlValue::Short),
                DfdlSimpleType::Byte => clean_int.parse::<i8>().map(DfdlValue::Byte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if !is_valid_integer_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            let canon = canonicalize_integer_lexical(clean);
            if canon.starts_with('-') {
                return Err(signedness_mismatch_err(&clean, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => canon.parse::<u64>().map(DfdlValue::UnsignedLong),
                DfdlSimpleType::UnsignedInt => canon.parse::<u32>().map(DfdlValue::UnsignedInt),
                DfdlSimpleType::UnsignedShort => canon.parse::<u16>().map(DfdlValue::UnsignedShort),
                DfdlSimpleType::UnsignedByte => canon.parse::<u8>().map(DfdlValue::UnsignedByte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        DfdlSimpleType::Float => {
            if !crate::infoset::value::is_valid_xsd_float_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            let v = match clean {
                "INF" => f32::INFINITY,
                "-INF" => f32::NEG_INFINITY,
                "NaN" => f32::NAN,
                _ => clean.parse::<f32>().map_err(|_| range_parse_err(&clean, st))?,
            };
            Ok(DfdlValue::Float(v))
        }
        DfdlSimpleType::Double => {
            if !crate::infoset::value::is_valid_xsd_float_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            let v = match clean {
                "INF" => f64::INFINITY,
                "-INF" => f64::NEG_INFINITY,
                "NaN" => f64::NAN,
                _ => clean.parse::<f64>().map_err(|_| range_parse_err(&clean, st))?,
            };
            Ok(DfdlValue::Double(v))
        }
        DfdlSimpleType::Date => {
            if !crate::infoset::value::is_valid_xsd_date(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Failed to parse xs:date from text: '{}'", clean),
                ));
            }
            Ok(DfdlValue::Date(alloc::string::ToString::to_string(clean)))
        }
        DfdlSimpleType::Time => {
            if !crate::infoset::value::is_valid_xsd_time(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Failed to parse xs:time from text: '{}'", clean),
                ));
            }
            Ok(DfdlValue::Time(alloc::string::ToString::to_string(clean)))
        }
        DfdlSimpleType::DateTime => {
            if !crate::infoset::value::is_valid_xsd_datetime(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Failed to parse xs:dateTime from text: '{}'",
                        clean
                    ),
                ));
            }
            Ok(DfdlValue::DateTime(alloc::string::ToString::to_string(clean)))
        }
        DfdlSimpleType::Decimal => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", clean),
                ));
            }
            Ok(DfdlValue::Decimal(canonicalize_decimal_lexical(clean)))
        }
        DfdlSimpleType::Integer => {
            if !is_valid_integer_lexical(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:integer", clean),
                ));
            }
            let canon = canonicalize_integer_lexical(clean);
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&canon),
            )?;
            Ok(DfdlValue::Decimal(canon))
        }
        DfdlSimpleType::NonNegativeInteger => {
            if !is_valid_integer_lexical(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                ));
            }
            let canon = canonicalize_integer_lexical(clean);
            if canon.starts_with('-') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                ));
            }
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&canon),
            )?;
            Ok(DfdlValue::Decimal(canon))
        }
        DfdlSimpleType::String => Ok(DfdlValue::String(alloc::string::String::from(s))),
        DfdlSimpleType::HexBinary => parse_hex_binary_str(&s, clean),
        DfdlSimpleType::Boolean => match clean {
            "true" | "1" => Ok(DfdlValue::Boolean(true)),
            "false" | "0" => Ok(DfdlValue::Boolean(false)),
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Cannot convert '{}' to xs:boolean", raw_val),
            )),
        },
    }
}

pub(crate) fn coerce_and_validate_ivc_value_with_positive(
    raw_val: &DfdlValue,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let is_primitive_int = matches!(
        raw_val,
        DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
    );
    if is_primitive_int {
        if let Some(val_num) = raw_val.as_i128() {
            return coerce_ivc_from_primitive_int(raw_val, val_num, st, is_positive_int);
        }
    }

    match (st, raw_val) {
        (DfdlSimpleType::Float, DfdlValue::Double(v)) => Ok(DfdlValue::Float(*v as f32)),
        (DfdlSimpleType::Double, DfdlValue::Float(v)) => Ok(DfdlValue::Double(*v as f64)),
        (
            st @ (DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte),
            DfdlValue::Double(d),
        ) => crate::infoset::value::coerce_float_to_int(*d, *st)
            .ok_or_else(|| range_parse_err(d, st)),
        (
            st @ (DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte),
            DfdlValue::Float(f),
        ) => crate::infoset::value::coerce_float_to_int(f64::from(*f), *st)
            .ok_or_else(|| range_parse_err(f, st)),
        (DfdlSimpleType::Decimal, DfdlValue::Double(v)) => {
            if !v.is_finite() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", v),
                ));
            }
            if *v == 0.0 {
                Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
            }
        }
        (DfdlSimpleType::Decimal, DfdlValue::Float(f)) => {
            if !f.is_finite() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", f),
                ));
            }
            if *f == 0.0 {
                Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{}", f)))
            }
        }
        (
            st @ (DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger),
            DfdlValue::Double(v),
        ) => coerce_float_to_integer_decimal(*v, *st, is_positive_int),
        (
            st @ (DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger),
            DfdlValue::Float(f),
        ) => coerce_float_to_integer_decimal(f64::from(*f), *st, is_positive_int),
        (DfdlSimpleType::Decimal | DfdlSimpleType::Integer, DfdlValue::Long(v)) => {
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Long(v)) => {
            if *v < 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::Decimal | DfdlSimpleType::Integer, DfdlValue::Int(v)) => {
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Int(v)) => {
            if *v < 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (st, DfdlValue::Decimal(s)) => coerce_ivc_from_decimal_str(raw_val, s, st, is_positive_int),
        (st, DfdlValue::String(s)) => coerce_ivc_from_string(raw_val, s, st, is_positive_int),
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(_))
        | (DfdlSimpleType::HexBinary, DfdlValue::HexBinary(_))
        | (DfdlSimpleType::Date, DfdlValue::Date(_))
        | (DfdlSimpleType::Time, DfdlValue::Time(_))
        | (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
        | (DfdlSimpleType::Float, DfdlValue::Float(_))
        | (DfdlSimpleType::Double, DfdlValue::Double(_)) => Ok(raw_val.clone()),
        (DfdlSimpleType::String, DfdlValue::HexBinary(bytes)) => {
            let mut hex = alloc::string::String::with_capacity(bytes.len().saturating_mul(2));
            for &b in bytes {
                use core::fmt::Write as _;
                let _ = write!(hex, "{:02X}", b);
            }
            Ok(DfdlValue::String(hex))
        }
        (
            DfdlSimpleType::String,
            DfdlValue::Boolean(_)
            | DfdlValue::Float(_)
            | DfdlValue::Double(_)
            | DfdlValue::Date(_)
            | DfdlValue::Time(_)
            | DfdlValue::DateTime(_),
        ) => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

/// Returns `true` when `s` is a valid XSD decimal lexical string (`[+-]?(\d+(\.\d*)?|\.\d+)`),
/// optionally allowing scientific notation exponents (`[eE][+-]?\d+`).
pub(crate) fn is_valid_decimal_lexical(s: &str, allow_exponent: bool) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    if body.is_empty() {
        return false;
    }
    let (mantissa, exp_opt) = if allow_exponent {
        match body.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e)),
            None => (body, None),
        }
    } else {
        (body, None)
    };
    let mut seen_dot = false;
    let mut seen_digit = false;
    for &b in mantissa.as_bytes() {
        if b == b'.' && !seen_dot {
            seen_dot = true;
        } else if b.is_ascii_digit() {
            seen_digit = true;
        } else {
            return false;
        }
    }
    if !seen_digit {
        return false;
    }
    if let Some(exp) = exp_opt {
        let exp_digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

/// Returns `true` when `s` is a valid XSD integer lexical string (`[+-]?\d+`).
fn is_valid_integer_lexical(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

/// Returns `true` when a valid integer lexical string is `<= 0`.
fn is_non_positive_integer_lexical(s: &str) -> bool {
    s.starts_with('-')
        || s.strip_prefix('+')
            .unwrap_or(s)
            .bytes()
            .all(|b| b == b'0')
}

/// Canonicalizes an integer lexical string (`"+007"` -> `"7"`, `"-00"` -> `"0"`).
fn canonicalize_integer_lexical(raw: &str) -> alloc::string::String {
    let trimmed = raw.trim();
    let is_neg = trimmed.starts_with('-');
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed).trim_start_matches('0');
    if unsigned.is_empty() {
        alloc::string::String::from("0")
    } else if is_neg {
        alloc::format!("-{}", unsigned)
    } else {
        alloc::string::String::from(unsigned)
    }
}

/// Canonicalizes a decimal lexical string (`"+00.50"` -> `"0.50"`, `"-0.00"` -> `"0.00"`)
/// while preserving trailing fractional zeros.
fn canonicalize_decimal_lexical(raw: &str) -> alloc::string::String {
    let trimmed = raw.trim();
    let is_neg = trimmed.starts_with('-');
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let (int_raw, frac_opt) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let int_trim = int_raw.trim_start_matches('0');
    let int_out = if int_trim.is_empty() { "0" } else { int_trim };
    let all_zero = int_trim.is_empty() && frac_opt.is_none_or(|f| f.bytes().all(|b| b == b'0'));
    let mut out = alloc::string::String::new();
    if is_neg && !all_zero {
        out.push('-');
    }
    out.push_str(int_out);
    if let Some(frac) = frac_opt {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Converts a finite `f64` value (truncated toward zero) into an integer-valued
/// `DfdlValue::Decimal`, enforcing non-negativity for `xs:nonNegativeInteger` and positive constraints.
fn coerce_float_to_integer_decimal(
    v: f64,
    st: DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    if !v.is_finite() {
        return Err(out_of_range_parse(&alloc::format!(
            "Parsed value {} out of range for {}",
            v,
            st.xsd_name()
        )));
    }
    let t = crate::infoset::value::trunc_f64_no_std(v);
    if st == DfdlSimpleType::NonNegativeInteger && t < 0.0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
        ));
    }
    if is_positive_int && t <= 0.0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to PositiveInteger", v),
        ));
    }
    // Every finite IEEE-754 `f64` with `|v| >= 2^52` is already an exact integer.
    let s = if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&t) {
        alloc::format!("{}", t as i64)
    } else {
        alloc::format!("{:.0}", t)
    };
    Ok(DfdlValue::Decimal(s))
}

/// Canonicalizes a lexical decimal string (e.g. `"+00.50"`, `"-0.0"`) into minimal comparable
/// representation (`"0.5"`, `"0"`) for typed logical comparisons without float rounding.
fn canonicalize_decimal_str(raw: &str) -> Option<alloc::string::String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (is_neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    let (int_raw, frac_raw) = match rest.find('.') {
        Some(dot) => (rest.get(..dot)?, rest.get(dot.saturating_add(1)..)?),
        None => (rest, ""),
    };
    if int_raw.is_empty() && frac_raw.is_empty() {
        return None;
    }
    if !int_raw.bytes().all(|b| b.is_ascii_digit()) || !frac_raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let int_trimmed = int_raw.trim_start_matches('0');
    let frac_trimmed = frac_raw.trim_end_matches('0');
    let is_zero = int_trimmed.is_empty() && frac_trimmed.is_empty();
    let mut out = alloc::string::String::new();
    if is_neg && !is_zero {
        out.push('-');
    }
    if int_trimmed.is_empty() {
        out.push('0');
    } else {
        out.push_str(int_trimmed);
    }
    if !frac_trimmed.is_empty() {
        out.push('.');
        out.push_str(frac_trimmed);
    }
    Some(out)
}

/// Parses a single literal `occursStopValue` or `nilValue` token into a typed [`DfdlValue`]
/// matching `st`, rejecting tokens that fail to parse cleanly for non-string types.
pub(crate) fn parse_typed_literal_token_with_positive(
    decoded_token: &str,
    st: DfdlSimpleType,
    is_positive_int: bool,
) -> Option<DfdlValue> {
    let clean = decoded_token.trim();
    match st {
        DfdlSimpleType::String => Some(DfdlValue::String(alloc::string::String::from(decoded_token))),
        DfdlSimpleType::Float => {
            if clean.eq_ignore_ascii_case("INF") || clean.eq_ignore_ascii_case("+INF") {
                Some(DfdlValue::Float(f32::INFINITY))
            } else if clean.eq_ignore_ascii_case("-INF") {
                Some(DfdlValue::Float(f32::NEG_INFINITY))
            } else if clean.eq_ignore_ascii_case("NaN") {
                Some(DfdlValue::Float(f32::NAN))
            } else {
                clean.parse::<f32>().ok().map(DfdlValue::Float)
            }
        }
        DfdlSimpleType::Double => {
            if clean.eq_ignore_ascii_case("INF") || clean.eq_ignore_ascii_case("+INF") {
                Some(DfdlValue::Double(f64::INFINITY))
            } else if clean.eq_ignore_ascii_case("-INF") {
                Some(DfdlValue::Double(f64::NEG_INFINITY))
            } else if clean.eq_ignore_ascii_case("NaN") {
                Some(DfdlValue::Double(f64::NAN))
            } else {
                clean.parse::<f64>().ok().map(DfdlValue::Double)
            }
        }
        DfdlSimpleType::Decimal => canonicalize_decimal_str(clean).map(DfdlValue::Decimal),
        DfdlSimpleType::Integer => {
            let dec = canonicalize_decimal_str(clean)?;
            if let Some((int_part, frac)) = dec.split_once('.') {
                if !frac.chars().all(|c| c == '0') {
                    return None;
                }
                Some(DfdlValue::Decimal(alloc::string::String::from(int_part)))
            } else {
                Some(DfdlValue::Decimal(dec))
            }
        }
        DfdlSimpleType::NonNegativeInteger => {
            let dec = canonicalize_decimal_str(clean)?;
            if dec.starts_with('-') {
                return None;
            }
            if let Some((int_part, frac)) = dec.split_once('.') {
                if !frac.chars().all(|c| c == '0') {
                    return None;
                }
                Some(DfdlValue::Decimal(alloc::string::String::from(int_part)))
            } else {
                Some(DfdlValue::Decimal(dec))
            }
        }
        DfdlSimpleType::Boolean => match clean {
            "true" | "1" => Some(DfdlValue::Boolean(true)),
            "false" | "0" => Some(DfdlValue::Boolean(false)),
            _ => None,
        },
        DfdlSimpleType::HexBinary => {
            if !clean.len().is_multiple_of(2) || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            coerce_and_validate_ivc_value_with_positive(
                &DfdlValue::String(alloc::string::String::from(clean)),
                &st,
                is_positive_int,
            )
            .ok()
            .filter(|v| matches!(v, DfdlValue::HexBinary(_)))
        }
        DfdlSimpleType::Date => {
            crate::infoset::value::is_valid_xsd_date(clean).then(|| DfdlValue::Date(alloc::string::String::from(clean)))
        }
        DfdlSimpleType::Time => {
            crate::infoset::value::is_valid_xsd_time(clean).then(|| DfdlValue::Time(alloc::string::String::from(clean)))
        }
        DfdlSimpleType::DateTime => {
            crate::infoset::value::is_valid_xsd_datetime(clean).then(|| DfdlValue::DateTime(alloc::string::String::from(clean)))
        }
        _ => coerce_and_validate_ivc_value_with_positive(
            &DfdlValue::String(alloc::string::String::from(clean)),
            &st,
            is_positive_int,
        )
        .ok()
        .filter(|v| !matches!(v, DfdlValue::String(_))),
    }
}

/// Effective DFDL representation for nil parsing/unparsing (§13.1, §13.14, §13.15):
/// `xs:string` always uses text representation and `xs:hexBinary` always uses binary.
#[inline]
pub(crate) fn effective_nil_representation_term(
    simple_type: Option<DfdlSimpleType>,
    rep: crate::schema::types::Representation,
) -> crate::schema::types::Representation {
    match simple_type {
        Some(DfdlSimpleType::String) => crate::schema::types::Representation::Text,
        Some(DfdlSimpleType::HexBinary) => crate::schema::types::Representation::Binary,
        _ => rep,
    }
}

/// Computes the byte width of one `nilKind="literalCharacter"` nil character under `eff_encoding`.
#[inline]
fn literal_nil_char_byte_width(
    eff_encoding: &crate::encoding::EncodingKind,
    nil_val: &str,
) -> usize {
    let first_alt = crate::kernel::shared::delimiters::first_delimiter_alternative(nil_val);
    if !first_alt.is_empty() {
        if let Ok(tokens) = crate::schema::semantic::parse_single_delim_tokens(first_alt) {
            if matches!(
                tokens.as_slice(),
                [crate::schema::semantic::DelimToken::RawByte(_)]
            ) {
                return 1;
            }
        }
        let decoded = crate::expr::properties::decode_dfdl_character_entities(first_alt);
        if let Some(ch) = decoded.chars().next() {
            let mut buf = [0u8; 4];
            let ch_str = ch.encode_utf8(&mut buf);
            return crate::encoding::encode_text_string(ch_str, eff_encoding)
                .len()
                .max(1);
        }
    }
    crate::encoding::encoding_unit_bits(eff_encoding)
        .div_ceil(8)
        .max(1)
}

/// Computes the number of `nilKind="literalCharacter"` characters expected or emitted per DFDL §13.15
/// using lowered SIR metadata.
#[allow(clippy::too_many_arguments)]
pub(crate) fn literal_character_repeat_count_term(
    explicit_len: Option<usize>,
    simple_type: Option<DfdlSimpleType>,
    term: &crate::schema::semantic::SemanticTerm,
    schema: &crate::schema::semantic::SemanticSchema,
    eff_encoding: &crate::encoding::EncodingKind,
    nil_val: &str,
    eff_len_kind: crate::schema::types::LengthKind,
) -> usize {
    let eff_rep = effective_nil_representation_term(simple_type, term.framing.representation);
    let imp_str_len = if eff_len_kind == crate::schema::types::LengthKind::Implicit {
        term.facets().and_then(|f| f.max_length.or(f.length))
    } else {
        None
    };
    literal_character_repeat_count_core(
        explicit_len,
        eff_rep,
        eff_len_kind,
        term.framing.length_units,
        imp_str_len,
        simple_type.and_then(|st| implicit_binary_nil_bytes_term(st, term, schema)),
        eff_encoding,
        nil_val,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn literal_character_repeat_count_core(
    explicit_len: Option<usize>,
    eff_rep: crate::schema::types::Representation,
    length_kind: crate::schema::types::LengthKind,
    length_units: crate::schema::types::LengthUnits,
    implicit_str_len: Option<usize>,
    implicit_bin_bytes: Option<usize>,
    eff_encoding: &crate::encoding::EncodingKind,
    nil_val: &str,
) -> usize {
    let char_byte_width = literal_nil_char_byte_width(eff_encoding, nil_val);
    let cb_opt = crate::encoding::encoding_char_bits(eff_encoding);
    let effective_len = explicit_len.or_else(|| {
        (eff_rep == crate::schema::types::Representation::Text
            && length_kind == crate::schema::types::LengthKind::Implicit)
            .then_some(implicit_str_len)
            .flatten()
    });
    match effective_len {
        Some(l) => match length_units {
            crate::schema::types::LengthUnits::Characters => l,
            crate::schema::types::LengthUnits::Bytes => {
                if let Some(cb) = cb_opt {
                    l.saturating_mul(8).checked_div(cb).unwrap_or(0)
                } else {
                    l.checked_div(char_byte_width).unwrap_or(0)
                }
            }
            crate::schema::types::LengthUnits::Bits => {
                if l == 0 {
                    0
                } else if let Some(cb) = cb_opt {
                    l.checked_div(cb).unwrap_or(0)
                } else {
                    l.checked_div(8)
                        .and_then(|b| b.checked_div(char_byte_width))
                        .unwrap_or(0)
                }
            }
        },
        None => {
            if eff_rep == crate::schema::types::Representation::Binary {
                let bytes = implicit_bin_bytes.unwrap_or(1);
                bytes.checked_div(char_byte_width).unwrap_or(1).max(1)
            } else {
                1
            }
        }
    }
}

/// Compares two [`DfdlValue`] instances by DFDL logical value under simple type `st`.
pub(crate) fn dfdl_values_logically_equal(
    lhs: &DfdlValue,
    rhs: &DfdlValue,
    st: DfdlSimpleType,
    ignore_case: bool,
) -> bool {
    match st {
        DfdlSimpleType::String => {
            let ls = match lhs {
                DfdlValue::String(s) => alloc::borrow::Cow::Borrowed(s.as_str()),
                other => alloc::borrow::Cow::Owned(alloc::format!("{}", other)),
            };
            let rs = match rhs {
                DfdlValue::String(s) => alloc::borrow::Cow::Borrowed(s.as_str()),
                other => alloc::borrow::Cow::Owned(alloc::format!("{}", other)),
            };
            if ignore_case {
                crate::kernel::shared::delimiters::eq_unicode_ignore_case(ls.as_ref(), rs.as_ref())
            } else {
                ls.as_ref() == rs.as_ref()
            }
        }
        DfdlSimpleType::Decimal
        | DfdlSimpleType::Integer
        | DfdlSimpleType::NonNegativeInteger => {
            let ls = alloc::format!("{}", lhs);
            let rs = alloc::format!("{}", rhs);
            match (canonicalize_decimal_str(&ls), canonicalize_decimal_str(&rs)) {
                (Some(a), Some(b)) => a == b,
                _ => ls == rs,
            }
        }
        DfdlSimpleType::Float | DfdlSimpleType::Double => {
            let lf = match lhs {
                DfdlValue::Float(v) => Some(f64::from(*v)),
                DfdlValue::Double(v) => Some(*v),
                other => other.as_i128().map(|n| n as f64),
            };
            let rf = match rhs {
                DfdlValue::Float(v) => Some(f64::from(*v)),
                DfdlValue::Double(v) => Some(*v),
                other => other.as_i128().map(|n| n as f64),
            };
            match (lf, rf) {
                (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()),
                _ => false,
            }
        }
        DfdlSimpleType::Boolean => match (lhs, rhs) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => a == b,
            _ => false,
        },
        DfdlSimpleType::HexBinary => match (lhs, rhs) {
            (DfdlValue::HexBinary(a), DfdlValue::HexBinary(b)) => a == b,
            _ => false,
        },
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            alloc::format!("{}", lhs).trim() == alloc::format!("{}", rhs).trim()
        }
        _ => match (lhs.as_i128(), rhs.as_i128()) {
            (Some(a), Some(b)) => a == b,
            _ => lhs == rhs,
        },
    }
}

/// Returns the implicit binary byte length used when `dfdl:nilKind="literalCharacter"` or
/// `"literalValue"` is evaluated or serialized on a binary simple element without an explicit length (DFDL §13.15).
pub(crate) fn implicit_binary_nil_bytes_term(
    st: DfdlSimpleType,
    term: &crate::schema::semantic::SemanticTerm,
    schema: &crate::schema::semantic::SemanticSchema,
) -> Option<usize> {
    let bin_num_rep = schema
        .term_binary_format(term.id)
        .map_or_else(Default::default, |b| b.binary_number_rep);
    let max_or_len = term.facets().and_then(|f| f.max_length.or(f.length));
    let bin_cal_rep = schema
        .term_calendar(term.id)
        .map_or_else(Default::default, |c| c.binary_rep);
    implicit_binary_nil_bytes_core(st, bin_num_rep, max_or_len, bin_cal_rep)
}

pub(crate) fn implicit_binary_nil_bytes_core(
    st: DfdlSimpleType,
    bin_num_rep: crate::schema::types::BinaryNumberRep,
    hex_max_or_len: Option<usize>,
    bin_cal_rep: crate::schema::types::BinaryCalendarRep,
) -> Option<usize> {
    match st {
        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => Some(1),
        DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
            (bin_num_rep == crate::schema::types::BinaryNumberRep::Binary).then_some(2)
        }
        DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
            (bin_num_rep == crate::schema::types::BinaryNumberRep::Binary).then_some(4)
        }
        DfdlSimpleType::Float | DfdlSimpleType::Boolean => Some(4),
        DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => {
            (bin_num_rep == crate::schema::types::BinaryNumberRep::Binary).then_some(8)
        }
        DfdlSimpleType::Double => Some(8),
        DfdlSimpleType::HexBinary => hex_max_or_len,
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            match bin_cal_rep {
                crate::schema::types::BinaryCalendarRep::BinarySeconds => Some(4),
                crate::schema::types::BinaryCalendarRep::BinaryMilliseconds => Some(8),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Validates and converts an evaluated `dfdl:length` expression value to a non-negative integer length (§12.3.3).
pub(crate) fn coerce_length_expr_value(val: &DfdlValue) -> DFDLResult<usize> {
    let make_err = |detail: &str| {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Runtime Schema Definition Error: {}", detail),
        )
    };
    match val {
        DfdlValue::Int(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Long(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Short(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Byte(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Int(_) | DfdlValue::Long(_) | DfdlValue::Short(_) | DfdlValue::Byte(_) => {
            Err(make_err(&alloc::format!(
                "dfdl:length expression result must be non-negative, evaluated to ({})",
                val
            )))
        }
        DfdlValue::UnsignedInt(v) => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::UnsignedLong(v) => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::UnsignedShort(v) => Ok(usize::from(*v)),
        DfdlValue::UnsignedByte(v) => Ok(usize::from(*v)),
        DfdlValue::Float(v) => {
            if *v < 0.0 {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    v
                )))
            } else {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be a non-negative integer, evaluated to Float ({})",
                    v
                )))
            }
        }
        DfdlValue::Double(v) => {
            if *v < 0.0 {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    v
                )))
            } else {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be a non-negative integer, evaluated to Double ({})",
                    v
                )))
            }
        }
        DfdlValue::Decimal(ref s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('-') {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    trimmed
                )))
            } else {
                crate::util::parse_non_neg_integral_decimal(trimmed).ok_or_else(|| {
                    make_err(&alloc::format!(
                        "dfdl:length expression result must be a non-negative integer, evaluated to ({})",
                        trimmed
                    ))
                })
            }
        }
        DfdlValue::String(ref s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('-') {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    trimmed
                )))
            } else {
                trimmed.parse::<usize>().map_err(|_| {
                    make_err(&alloc::format!(
                        "dfdl:length expression result must be a non-negative integer, evaluated to '{}'",
                        trimmed
                    ))
                })
            }
        }
        _ => Err(make_err(&alloc::format!(
            "dfdl:length expression result must be a non-negative integer, evaluated to ({})",
            val
        ))),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::coerce_length_expr_value;
    use crate::infoset::DfdlValue;

    #[test]
    fn test_rt04_coerce_length_expr_checked_conversions() {
        assert_eq!(coerce_length_expr_value(&DfdlValue::Byte(7)).unwrap(), 7);
        assert_eq!(coerce_length_expr_value(&DfdlValue::Short(512)).unwrap(), 512);
        assert_eq!(coerce_length_expr_value(&DfdlValue::Int(4096)).unwrap(), 4096);
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::UnsignedByte(255)).unwrap(),
            255
        );
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::UnsignedShort(65535)).unwrap(),
            65535
        );
        assert!(coerce_length_expr_value(&DfdlValue::Byte(-1)).is_err());
        assert!(coerce_length_expr_value(&DfdlValue::Long(-42)).is_err());
        assert!(coerce_length_expr_value(&DfdlValue::Decimal(
            "999999999999999999999999999999999999999".into()
        ))
        .is_err());
    }
}
