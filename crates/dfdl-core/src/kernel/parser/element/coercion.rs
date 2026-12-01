//! Type naming, expression result coercion, and IVC/OVC validation helpers.

extern crate alloc;
use alloc::vec::Vec;

use super::super::numbers::{
    parse_flexible_f64, parse_flexible_int_i64, parse_flexible_uint_u64,
};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::schema::ir::ResolvedProperties;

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
        (DfdlSimpleType::Long, DfdlValue::Int(_))
            | (DfdlSimpleType::Int, DfdlValue::Short(_))
            | (DfdlSimpleType::Int, DfdlValue::Byte(_))
            | (DfdlSimpleType::Short, DfdlValue::Byte(_))
            | (DfdlSimpleType::Decimal, DfdlValue::Double(_))
    );
    if compatible {
        return Ok(());
    }
    let msg = alloc::format!(
        "Schema Definition Error: The expression result type '{}' must be manually cast to '{}' when allowExpressionResultCoercion is false",
        raw_name, target_name
    );
    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
}

pub(crate) fn coerce_and_validate_ivc_value(
    raw_val: &DfdlValue,
    st: &DfdlSimpleType,
    props: &ResolvedProperties,
) -> DFDLResult<DfdlValue> {
    if let Some(val_num) = raw_val.as_i128() {
        let is_neg = raw_val.is_negative();
        return match st {
            DfdlSimpleType::Boolean => match val_num {
                1 => Ok(DfdlValue::Boolean(true)),
                0 => Ok(DfdlValue::Boolean(false)),
                _ => Ok(raw_val.clone()),
            },
            DfdlSimpleType::Int => {
                let i = i32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parsed value {} out of range for xs:int", raw_val),
                    )
                })?;
                Ok(DfdlValue::Int(i))
            }
            DfdlSimpleType::Long => {
                let l = i64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parsed value {} out of range for xs:long", raw_val),
                    )
                })?;
                Ok(DfdlValue::Long(l))
            }
            DfdlSimpleType::Short => {
                let s = i16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parsed value {} out of range for xs:short", raw_val),
                    )
                })?;
                Ok(DfdlValue::Short(s))
            }
            DfdlSimpleType::Byte => {
                let b = i8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parsed value {} out of range for xs:byte", raw_val),
                    )
                })?;
                Ok(DfdlValue::Byte(b))
            }
            DfdlSimpleType::UnsignedLong => {
                if is_neg {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedLong: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            raw_val
                        ),
                    ));
                }
                let u = u64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedLong",
                            raw_val
                        ),
                    )
                })?;
                Ok(DfdlValue::UnsignedLong(u))
            }
            DfdlSimpleType::UnsignedInt => {
                if is_neg {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedInt: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            raw_val
                        ),
                    ));
                }
                let u = u32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedInt",
                            raw_val
                        ),
                    )
                })?;
                Ok(DfdlValue::UnsignedInt(u))
            }
            DfdlSimpleType::UnsignedShort => {
                if is_neg {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedShort: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            raw_val
                        ),
                    ));
                }
                let u = u16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedShort",
                            raw_val
                        ),
                    )
                })?;
                Ok(DfdlValue::UnsignedShort(u))
            }
            DfdlSimpleType::UnsignedByte => {
                if is_neg {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedByte: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            raw_val
                        ),
                    ));
                }
                let u = u8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parsed value {} out of range for xs:unsignedByte",
                            raw_val
                        ),
                    )
                })?;
                Ok(DfdlValue::UnsignedByte(u))
            }
            DfdlSimpleType::Float => Ok(DfdlValue::Float(val_num as f32)),
            DfdlSimpleType::Double => Ok(DfdlValue::Double(val_num as f64)),
            DfdlSimpleType::Decimal => {
                if props.facets.min_inclusive.as_deref() == Some("0") && (val_num < 0 || is_neg) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", val_num),
                    ));
                }
                if props.facets.min_exclusive.as_deref() == Some("0") && (val_num <= 0 || is_neg) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Cannot convert '{}' to PositiveInteger", val_num),
                    ));
                }
                Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
            }
            DfdlSimpleType::String => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
            DfdlSimpleType::HexBinary => {
                let s = alloc::format!("{}", raw_val);
                let clean = s.trim();
                if clean.len() % 2 == 0 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
                    let mut bytes = Vec::with_capacity(clean.len() / 2);
                    for i in (0..clean.len()).step_by(2) {
                        if let (Some(h1), Some(h2)) = (
                            clean.as_bytes().get(i).and_then(|&b| (b as char).to_digit(16)),
                            clean.as_bytes().get(i.saturating_add(1)).and_then(|&b| (b as char).to_digit(16)),
                        ) {
                            bytes.push(((h1 << 4) | h2) as u8);
                        }
                    }
                    Ok(DfdlValue::HexBinary(bytes))
                } else {
                    Ok(raw_val.clone())
                }
            }
            _ => Ok(raw_val.clone()),
        };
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
        ) => coerce_float_to_int(*d, *st).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parsed value {} out of range for {}", d, st.xsd_name()),
            )
        }),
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
        ) => coerce_float_to_int(f64::from(*f), *st).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parsed value {} out of range for {}", f, st.xsd_name()),
            )
        }),
        (DfdlSimpleType::Decimal, DfdlValue::Double(v)) => {
            if props.facets.min_inclusive.as_deref() == Some("0") && *v < 0.0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::Decimal, DfdlValue::Long(v)) => {
            if props.facets.min_inclusive.as_deref() == Some("0") && *v < 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::Decimal, DfdlValue::Int(v)) => {
            if props.facets.min_inclusive.as_deref() == Some("0") && *v < 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::Float, DfdlValue::Decimal(s)) => parse_flexible_f64(s.trim())
            .map(|v| DfdlValue::Float(v as f32))
            .ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:float", s),
                )
            }),
        (DfdlSimpleType::Double, DfdlValue::Decimal(s)) => parse_flexible_f64(s.trim())
            .map(DfdlValue::Double)
            .ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for xs:double", s),
                )
            }),
        (st, DfdlValue::String(s) | DfdlValue::Decimal(s)) => {
            let clean = s.trim();
            match st {
                DfdlSimpleType::Int => {
                    let v = parse_flexible_int_i64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:int", clean),
                        )
                    })?;
                    let i = i32::try_from(v).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:int", clean),
                        )
                    })?;
                    Ok(DfdlValue::Int(i))
                }
                DfdlSimpleType::Long => {
                    let v = parse_flexible_int_i64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:long", clean),
                        )
                    })?;
                    Ok(DfdlValue::Long(v))
                }
                DfdlSimpleType::Short => {
                    let v = parse_flexible_int_i64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:short", clean),
                        )
                    })?;
                    let s_val = i16::try_from(v).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:short", clean),
                        )
                    })?;
                    Ok(DfdlValue::Short(s_val))
                }
                DfdlSimpleType::Byte => {
                    let v = parse_flexible_int_i64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:byte", clean),
                        )
                    })?;
                    let b = i8::try_from(v).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:byte", clean),
                        )
                    })?;
                    Ok(DfdlValue::Byte(b))
                }
                DfdlSimpleType::UnsignedLong => {
                    if clean.starts_with('-') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedLong: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                                clean
                            ),
                        ));
                    }
                    let u = parse_flexible_uint_u64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedLong",
                                clean
                            ),
                        )
                    })?;
                    Ok(DfdlValue::UnsignedLong(u))
                }
                DfdlSimpleType::UnsignedInt => {
                    if clean.starts_with('-') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedInt: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                                clean
                            ),
                        ));
                    }
                    let u = parse_flexible_uint_u64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedInt",
                                clean
                            ),
                        )
                    })?;
                    let u32_val = u32::try_from(u).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedInt",
                                clean
                            ),
                        )
                    })?;
                    Ok(DfdlValue::UnsignedInt(u32_val))
                }
                DfdlSimpleType::UnsignedShort => {
                    if clean.starts_with('-') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedShort: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                                clean
                            ),
                        ));
                    }
                    let u = parse_flexible_uint_u64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedShort",
                                clean
                            ),
                        )
                    })?;
                    let u16_val = u16::try_from(u).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedShort",
                                clean
                            ),
                        )
                    })?;
                    Ok(DfdlValue::UnsignedShort(u16_val))
                }
                DfdlSimpleType::UnsignedByte => {
                    if clean.starts_with('-') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedByte: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                                clean
                            ),
                        ));
                    }
                    let u = parse_flexible_uint_u64(clean).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedByte",
                                clean
                            ),
                        )
                    })?;
                    let u8_val = u8::try_from(u).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedByte",
                                clean
                            ),
                        )
                    })?;
                    Ok(DfdlValue::UnsignedByte(u8_val))
                }
                DfdlSimpleType::Float => parse_flexible_f64(clean)
                    .map(|v| DfdlValue::Float(v as f32))
                    .ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:float", clean),
                        )
                    }),
                DfdlSimpleType::Double => parse_flexible_f64(clean)
                    .map(DfdlValue::Double)
                    .ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parsed value {} out of range for xs:float", clean),
                        )
                    }),
                DfdlSimpleType::Date => {
                    let year_str = if clean.starts_with('-') {
                        clean.get(1..).unwrap_or("").split('-').next().unwrap_or("")
                    } else {
                        clean.split('-').next().unwrap_or("")
                    };
                    if year_str.len() < 4 || year_str.parse::<u32>().is_err() || !clean.contains('-') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Failed to parse xs:date from text: '{}'", clean),
                        ));
                    }
                    Ok(DfdlValue::Date(alloc::string::ToString::to_string(clean)))
                }
                DfdlSimpleType::Time => {
                    if !clean.contains(':') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Failed to parse xs:time from text: '{}'", clean),
                        ));
                    }
                    Ok(DfdlValue::Time(alloc::string::ToString::to_string(clean)))
                }
                DfdlSimpleType::DateTime => {
                    if !clean.contains('-') || !clean.contains(':') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Failed to parse xs:dateTime from text: '{}'", clean),
                        ));
                    }
                    Ok(DfdlValue::DateTime(alloc::string::ToString::to_string(clean)))
                }
                DfdlSimpleType::Decimal => {
                    if props.facets.min_inclusive.as_deref() == Some("0") && clean.starts_with('-') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                        ));
                    }
                    Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(clean)))
                }
                DfdlSimpleType::String => {
                    Ok(DfdlValue::String(s.clone()))
                }
                DfdlSimpleType::HexBinary => {
                    if clean.len() % 2 == 0 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
                        let mut bytes = Vec::with_capacity(clean.len() / 2);
                        for i in (0..clean.len()).step_by(2) {
                            if let (Some(h1), Some(h2)) = (
                                clean.as_bytes().get(i).and_then(|&b| (b as char).to_digit(16)),
                                clean.as_bytes().get(i.saturating_add(1)).and_then(|&b| (b as char).to_digit(16)),
                            ) {
                                bytes.push(((h1 << 4) | h2) as u8);
                            }
                        }
                        Ok(DfdlValue::HexBinary(bytes))
                    } else {
                        Ok(raw_val.clone())
                    }
                }
                DfdlSimpleType::Boolean => match clean {
                    "true" | "1" => Ok(DfdlValue::Boolean(true)),
                    "false" | "0" => Ok(DfdlValue::Boolean(false)),
                    _ => Ok(raw_val.clone()),
                },
            }
        }
        _ => {
            if raw_val.is_negative() {
                if props.facets.min_inclusive.as_deref() == Some("0") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", raw_val),
                    ));
                }
                match st {
                    DfdlSimpleType::UnsignedLong
                    | DfdlSimpleType::UnsignedInt
                    | DfdlSimpleType::UnsignedShort
                    | DfdlSimpleType::UnsignedByte => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:{:?}: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                                raw_val, st
                            ),
                        ));
                    }
                    _ => {}
                }
            }
            Ok(raw_val.clone())
        }
    }
}

/// Converts a finite `f64` value (truncated toward zero) into an integer [`DfdlValue`],
/// returning `None` when non-finite or outside the target XSD integer range.
fn coerce_float_to_int(v: f64, st: DfdlSimpleType) -> Option<DfdlValue> {
    if !v.is_finite() {
        return None;
    }
    match st {
        DfdlSimpleType::Int => {
            (-2_147_483_648.0..=2_147_483_647.0).contains(&v).then_some(DfdlValue::Int(v as i32))
        }
        DfdlSimpleType::Long => {
            // `-2^63` is exact in IEEE 754 `f64`; `2^63` overflows `i64`.
            (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0)
                .contains(&v)
                .then_some(DfdlValue::Long(v as i64))
        }
        DfdlSimpleType::Short => {
            (-32_768.0..=32_767.0).contains(&v).then_some(DfdlValue::Short(v as i16))
        }
        DfdlSimpleType::Byte => {
            (-128.0..=127.0).contains(&v).then_some(DfdlValue::Byte(v as i8))
        }
        DfdlSimpleType::UnsignedLong => {
            (0.0..18_446_744_073_709_551_616.0)
                .contains(&v)
                .then_some(DfdlValue::UnsignedLong(v as u64))
        }
        DfdlSimpleType::UnsignedInt => {
            (0.0..=4_294_967_295.0).contains(&v).then_some(DfdlValue::UnsignedInt(v as u32))
        }
        DfdlSimpleType::UnsignedShort => {
            (0.0..=65_535.0).contains(&v).then_some(DfdlValue::UnsignedShort(v as u16))
        }
        DfdlSimpleType::UnsignedByte => {
            (0.0..=255.0).contains(&v).then_some(DfdlValue::UnsignedByte(v as u8))
        }
        _ => None,
    }
}
