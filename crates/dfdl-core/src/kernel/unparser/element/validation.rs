//! Unparse value validation, PUA remapping, calendar validation, and content bit measurement.

extern crate alloc;

use super::super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement};
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::sink::VecByteSink;
use crate::schema::ir::{CompiledSchema, ResolvedProperties, TermKind};

pub(crate) fn remap_pua_to_raw_chars(text: &str) -> alloc::string::String {
    let mut out = alloc::string::String::with_capacity(text.len());
    for c in text.chars() {
        let u = c as u32;
        if (0xE000..=0xE01F).contains(&u) || (0xE080..=0xE09F).contains(&u) {
            if let Some(mapped) = core::char::from_u32(u.saturating_sub(0xE000)) {
                out.push(mapped);
            } else {
                out.push(c);
            }
        } else if u == 0xE07F {
            out.push('\x7F');
        } else {
            out.push(c);
        }
    }
    out
}


pub(crate) fn validate_text_number_rounding(val: &DfdlValue, props: &ResolvedProperties) -> DFDLResult<()> {
    if props.text_number_rounding_mode() != crate::schema::ir::TextNumberRoundingMode::RoundUnnecessary {
        return Ok(());
    }
    let pat = match props.text_number_pattern() {
        Some(p) => p,
        None => return Ok(()),
    };
    let pos_pat = pat.split(';').next().unwrap_or(pat);
    let max_frac_digits = if let Some(dot_pos) = pos_pat.find('.') {
        let start = dot_pos.saturating_add(1);
        pos_pat.get(start..).unwrap_or("")
            .chars()
            .take_while(|c| *c == '#' || *c == '0')
            .count()
    } else {
        0
    };
    let val_str = match val {
        DfdlValue::Decimal(s) => s.clone(),
        DfdlValue::Float(f) => alloc::format!("{}", f),
        DfdlValue::Double(d) => alloc::format!("{}", d),
        _ => return Ok(()),
    };
    if let Some(dot_idx) = val_str.find('.') {
        let start = dot_idx.saturating_add(1);
        let frac_str = val_str.get(start..).unwrap_or("");
        let trimmed_frac = frac_str.trim_end_matches('0');
        if trimmed_frac.len() > max_frac_digits {
            let msg = alloc::format!(
                "Unparse Error: rounding is required for value '{}' with pattern '{}' but textNumberRoundingMode is 'roundUnnecessary'",
                val_str, pat
            );
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }
    }
    Ok(())
}

pub(crate) fn validate_unparse_value(
    val: &DfdlValue,
    st: &crate::infoset::DfdlSimpleType,
    props: &ResolvedProperties,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> DFDLResult<()> {
    if props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Bcd && val.is_negative() {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: bcd only positive, cannot be negative: {}",
                val
            ),
        ));
    }

    if !props.decimal_signed && val.is_negative() {
        let rep_msg = match props.binary_number_rep {
            crate::schema::ir::BinaryNumberRep::Packed
            | crate::schema::ir::BinaryNumberRep::Ibm4690Packed => {
                "Packed binary negative decimalSigned no"
            }
            _ => "Binary negative decimalSigned no",
        };
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: {}: cannot unparse negative value {} when decimalSigned is 'no'{}",
                rep_msg,
                val,
                if *st == crate::infoset::DfdlSimpleType::Decimal
                    && props.facets.min_inclusive.as_deref() == Some("0")
                {
                    " (out of range for type xs:nonNegativeInteger)"
                } else {
                    ""
                }
            ),
        ));
    }

    if props.representation == crate::schema::ir::Representation::Text
        && props.text_standard_base != 10
        && val.is_negative()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                val,
                props.text_standard_base
            ),
        ));
    }

    if props.representation == crate::schema::ir::Representation::Text
        && props.text_standard_base != 10
    {
        return Ok(());
    }

    // Fast-path: When the infoset value matches the expected simple type, it is already valid by definition.
    match (st, val) {
        (crate::infoset::DfdlSimpleType::Int, DfdlValue::Int(_))
        | (crate::infoset::DfdlSimpleType::Long, DfdlValue::Long(_))
        | (crate::infoset::DfdlSimpleType::Short, DfdlValue::Short(_))
        | (crate::infoset::DfdlSimpleType::Byte, DfdlValue::Byte(_))
        | (crate::infoset::DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(_))
        | (crate::infoset::DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(_))
        | (crate::infoset::DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(_))
        | (crate::infoset::DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(_))
        | (crate::infoset::DfdlSimpleType::Boolean, DfdlValue::Boolean(_))
        | (crate::infoset::DfdlSimpleType::Float, DfdlValue::Float(_))
        | (crate::infoset::DfdlSimpleType::Double, DfdlValue::Double(_))
        | (crate::infoset::DfdlSimpleType::String, DfdlValue::String(_)) => return Ok(()),
        _ => {}
    }

    match st {
        crate::infoset::DfdlSimpleType::Int => {
            if let Some(val_num) = val.as_i128() {
                i32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:int", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i32>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:int", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Long => {
            if let Some(val_num) = val.as_i128() {
                i64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:long", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i64>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:long", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Short => {
            if let Some(val_num) = val.as_i128() {
                i16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:short", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i16>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:short", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Byte => {
            if let Some(val_num) = val.as_i128() {
                i8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:byte", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i8>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:byte", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedLong => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedLong",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedLong",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<u64>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedLong",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedInt => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedInt",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedInt",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<u32>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedInt",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedShort => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedShort",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedShort",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<u16>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedShort",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedByte => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedByte",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedByte",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<u8>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedByte",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Double => {
            if let DfdlValue::String(ref s) = val {
                let trimmed = s.trim();
                if trimmed.parse::<f64>().is_err() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:double", trimmed),
                    ));
                }
            }
        }
        crate::infoset::DfdlSimpleType::Float => {
            if let DfdlValue::String(ref s) = val {
                let trimmed = s.trim();
                if trimmed.parse::<f32>().is_err() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:float", trimmed),
                    ));
                }
            }
        }
        crate::infoset::DfdlSimpleType::HexBinary => {
            if let DfdlValue::String(ref s) = val {
                let clean = s.trim();
                if props.is_blob() {
                    if clean.chars().any(|c| c.is_whitespace() || c == '\'') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Illegal character in blob URI: {}",
                                clean
                            ),
                        ));
                    }
                    if let Some((scheme, _)) = clean.split_once(':') {
                        if scheme.eq_ignore_ascii_case("file") {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Unable to open blob for reading: {}",
                                    clean
                                ),
                            ));
                        } else if scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Blob URI must be a file: {}",
                                    clean
                                ),
                            ));
                        }
                    } else {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Unable to open blob for reading: {}",
                                clean
                            ),
                        ));
                    }
                }
                if clean.len() % 2 != 0 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:hexBinary: even number of characters required",
                            clean
                        ),
                    ));
                }
                if !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:hexBinary: invalid hex digits",
                            clean
                        ),
                    ));
                }
                if let Some(max_len) = max_hex_binary_length_in_bytes {
                    let hex_len = clean.len() / 2;
                    if hex_len > max_len {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                hex_len, max_len
                            ),
                        ));
                    }
                }
                if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                    if let Some(exp_len) = props.length {
                        let exp_bits = match props.length_units {
                            crate::schema::ir::LengthUnits::Bits => exp_len,
                            crate::schema::ir::LengthUnits::Bytes
                            | crate::schema::ir::LengthUnits::Characters => {
                                exp_len.saturating_mul(8)
                            }
                        };
                        let data_bytes = clean.len() / 2;
                        let max_bytes = exp_bits.div_ceil(8);
                        if data_bytes > max_bytes {
                            let label = if props.is_blob() {
                                "Blob length"
                            } else {
                                "xs:hexBinary calculated length"
                            };
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                                    label, data_bytes.saturating_mul(8), exp_bits
                                ),
                            ));
                        }
                    }
                }
            } else if let DfdlValue::HexBinary(ref b) = val {
                if let Some(max_len) = max_hex_binary_length_in_bytes {
                    if b.len() > max_len {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                b.len(), max_len
                            ),
                        ));
                    }
                }
                if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                    if let Some(exp_len) = props.length {
                        let exp_bits = match props.length_units {
                            crate::schema::ir::LengthUnits::Bits => exp_len,
                            crate::schema::ir::LengthUnits::Bytes
                            | crate::schema::ir::LengthUnits::Characters => {
                                exp_len.saturating_mul(8)
                            }
                        };
                        let max_bytes = exp_bits.div_ceil(8);
                        if b.len() > max_bytes {
                            let label = if props.is_blob() {
                                "Blob length"
                            } else {
                                "xs:hexBinary calculated length"
                            };
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                                    label, b.len().saturating_mul(8), exp_bits
                                ),
                            ));
                        }
                    }
                }
            }
        }
        crate::infoset::DfdlSimpleType::Boolean => match val {
            DfdlValue::Boolean(_) => {}
            DfdlValue::String(ref s) => {
                let trimmed = s.trim();
                if !matches!(trimmed, "true" | "false" | "1" | "0") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value '{}' is not a valid xs:boolean", trimmed),
                    ));
                }
            }
            _ => {
                let str_rep = alloc::format!("{}", val);
                let trimmed = str_rep.trim();
                if !matches!(trimmed, "true" | "false" | "1" | "0") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value '{}' is not a valid xs:boolean", trimmed),
                    ));
                }
            }
        },
        crate::infoset::DfdlSimpleType::Date
        | crate::infoset::DfdlSimpleType::Time
        | crate::infoset::DfdlSimpleType::DateTime => {
            let str_rep;
            let clean = match val {
                DfdlValue::String(s)
                | DfdlValue::Time(s)
                | DfdlValue::Date(s)
                | DfdlValue::DateTime(s) => s.as_str().trim(),
                _ => {
                    str_rep = alloc::format!("{}", val);
                    str_rep.trim()
                }
            };
            match st {
                crate::infoset::DfdlSimpleType::Time => {
                    if !is_valid_xs_time(clean) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Unparse Error: Value '{}' is not a valid xs:time", clean),
                        ));
                    }
                }
                crate::infoset::DfdlSimpleType::Date => {
                    if !is_valid_xs_date(clean) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Unparse Error: Value '{}' is not a valid xs:date", clean),
                        ));
                    }
                }
                crate::infoset::DfdlSimpleType::DateTime if !is_valid_xs_date_time(clean) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value '{}' is not a valid xs:dateTime", clean),
                    ));
                }
                _ => {}
            }
        }
        crate::infoset::DfdlSimpleType::Decimal => {
            let str_rep;
            let trimmed = match val {
                DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim(),
                _ => {
                    str_rep = alloc::format!("{}", val);
                    str_rep.trim()
                }
            };
            if props.facets.min_inclusive.as_deref() == Some("0") {
                let is_non_neg_int = !trimmed.starts_with('-')
                    && !trimmed.contains('.')
                    && trimmed
                        .strip_prefix('+')
                        .unwrap_or(trimmed)
                        .chars()
                        .all(|c| c.is_ascii_digit());
                if !is_non_neg_int {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:nonNegativeInteger (out of range for type xs:nonNegativeInteger)",
                            trimmed
                        ),
                    ));
                }
            } else if props.facets.fraction_digits == Some(0) {
                let is_int = !trimmed.contains('.')
                    && !trimmed.is_empty()
                    && trimmed
                        .strip_prefix('+')
                        .or_else(|| trimmed.strip_prefix('-'))
                        .unwrap_or(trimmed)
                        .chars()
                        .all(|c| c.is_ascii_digit());
                if !is_int {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:integer",
                            trimmed
                        ),
                    ));
                }
            } else {
                let body = trimmed
                    .strip_prefix('+')
                    .or_else(|| trimmed.strip_prefix('-'))
                    .unwrap_or(trimmed);
                let (mantissa, exp_opt) = match body.split_once(['e', 'E']) {
                    Some((m, e)) => (m, Some(e)),
                    None => (body, None),
                };
                let mut dot_count = 0usize;
                let mut has_digit = false;
                let mut valid_dec = true;
                for c in mantissa.chars() {
                    if c == '.' {
                        dot_count = dot_count.saturating_add(1);
                        if dot_count > 1 {
                            valid_dec = false;
                            break;
                        }
                    } else if c.is_ascii_digit() {
                        has_digit = true;
                    } else {
                        valid_dec = false;
                        break;
                    }
                }
                if let Some(exp) = exp_opt {
                    let exp_digits = exp
                        .strip_prefix('+')
                        .or_else(|| exp.strip_prefix('-'))
                        .unwrap_or(exp);
                    if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
                        valid_dec = false;
                    }
                }
                if !valid_dec || !has_digit {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:decimal",
                            trimmed
                        ),
                    ));
                }
            }
        }
        _ => {}
    }

    if let Some(explicit_len) = props.length {
        let bits = explicit_len.saturating_mul(8);
        if bits > 0 && bits < 64 {
            if let Some(v_i128) = val.as_i128() {
                if val.is_negative() {
                    let shift = (bits.saturating_sub(1)) as u32;
                    let min_val = 0_i128.saturating_sub(1_i128.checked_shl(shift).unwrap_or(0));
                    if v_i128 < min_val {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                                val,
                                bits
                            ),
                        ));
                    }
                } else {
                    let max_val = (1_i128 << bits).saturating_sub(1);
                    if v_i128 > max_val {
                        let is_unsigned = matches!(
                            st,
                            crate::infoset::DfdlSimpleType::UnsignedLong
                                | crate::infoset::DfdlSimpleType::UnsignedInt
                                | crate::infoset::DfdlSimpleType::UnsignedShort
                                | crate::infoset::DfdlSimpleType::UnsignedByte
                        );
                        let kind_str = if is_unsigned { "unsigned" } else { "signed" };
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value {} cannot fit in {} binary number {} bit(s)",
                                val,
                                kind_str,
                                bits
                            ),
                        ));
                    }
                }
            }
        }
    }

    Ok(())
}

fn is_valid_xs_time(clean: &str) -> bool {
    let time_no_tz = if let Some(stripped) = clean.strip_suffix('Z') {
        stripped
    } else if let Some(idx) = clean.rfind('+').or_else(|| clean.rfind('-')) {
        let (t, tz) = clean.split_at(idx);
        let tz_digits = &tz[1..];
        let mut tz_iter = tz_digits.split(':');
        let Some(tz_h_str) = tz_iter.next() else { return false; };
        let Some(tz_m_str) = tz_iter.next() else { return false; };
        if tz_iter.next().is_some() || tz_h_str.len() != 2 || tz_m_str.len() != 2 {
            return false;
        }
        let (Some(tz_h), Some(tz_m)) = (tz_h_str.parse::<u32>().ok(), tz_m_str.parse::<u32>().ok()) else {
            return false;
        };
        if tz_h > 14 || tz_m > 59 || (tz_h == 14 && tz_m != 0) {
            return false;
        }
        t
    } else {
        clean
    };

    let (time_main, frac) = if let Some((tm, f)) = time_no_tz.split_once('.') {
        if f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        (tm, Some(f))
    } else {
        (time_no_tz, None)
    };

    let mut parts = time_main.split(':');
    let Some(h_str) = parts.next() else { return false; };
    let Some(m_str) = parts.next() else { return false; };
    let Some(s_str) = parts.next() else { return false; };
    if parts.next().is_some() {
        return false;
    }
    if h_str.len() != 2 || m_str.len() != 2 || s_str.len() != 2 {
        return false;
    }
    let (Some(h), Some(m), Some(s)) = (
        h_str.parse::<u32>().ok(),
        m_str.parse::<u32>().ok(),
        s_str.parse::<u32>().ok(),
    ) else {
        return false;
    };

    if h == 24 {
        m == 0 && s == 0 && frac.is_none_or(|f| f.chars().all(|c| c == '0'))
    } else {
        h < 24 && m < 60 && s < 60
    }
}

fn is_valid_xs_date(clean: &str) -> bool {
    let date_no_tz = if let Some(stripped) = clean.strip_suffix('Z') {
        stripped
    } else if let Some(idx) = clean.rfind('+').or_else(|| {
        let mut dash_count: usize = 0;
        let mut tz_dash_idx = None;
        for (i, c) in clean.char_indices() {
            if c == '-' {
                dash_count = dash_count.saturating_add(1);
                let min_dashes = if clean.starts_with('-') { 3 } else { 2 };
                if dash_count > min_dashes {
                    tz_dash_idx = Some(i);
                    break;
                }
            }
        }
        tz_dash_idx
    }) {
        let (d, tz) = clean.split_at(idx);
        let tz_digits = &tz[1..];
        let mut tz_iter = tz_digits.split(':');
        let Some(tz_h_str) = tz_iter.next() else { return false; };
        let Some(tz_m_str) = tz_iter.next() else { return false; };
        if tz_iter.next().is_some() || tz_h_str.len() != 2 || tz_m_str.len() != 2 {
            return false;
        }
        let (Some(tz_h), Some(tz_m)) = (tz_h_str.parse::<u32>().ok(), tz_m_str.parse::<u32>().ok()) else {
            return false;
        };
        if tz_h > 14 || tz_m > 59 || (tz_h == 14 && tz_m != 0) {
            return false;
        }
        d
    } else {
        clean
    };

    let is_neg = date_no_tz.starts_with('-');
    let abs_date = if is_neg { &date_no_tz[1..] } else { date_no_tz };
    let mut parts = abs_date.split('-');
    let Some(y_str) = parts.next() else { return false; };
    let Some(m_str) = parts.next() else { return false; };
    let Some(d_str) = parts.next() else { return false; };
    if parts.next().is_some() {
        return false;
    }
    if y_str.len() < 4 || m_str.len() != 2 || d_str.len() != 2 {
        return false;
    }
    let (Some(y), Some(m), Some(d)) = (
        y_str.parse::<i64>().ok(),
        m_str.parse::<u32>().ok(),
        d_str.parse::<u32>().ok(),
    ) else {
        return false;
    };
    if y < 0 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return false;
    }
    let eff_y = if is_neg { y.saturating_neg() } else { y };
    let is_leap = (eff_y % 4 == 0 && eff_y % 100 != 0) || (eff_y % 400 == 0);
    let max_days = match m {
        2 => if is_leap { 29 } else { 28 },
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    d <= max_days
}

fn is_valid_xs_date_time(clean: &str) -> bool {
    if let Some((d, t)) = clean.split_once('T') {
        is_valid_xs_date(d) && is_valid_xs_time(t)
    } else {
        false
    }
}

/// Measures the exact value length in bits of an infoset element according to schema (§17).
///
/// For complex elements, unparses children with their alignment and formatting, but excludes
/// outer initiator, terminator, and outer framing.
/// For simple elements, unparses the value without framing.
pub fn measure_element_content_bits(
    schema: &CompiledSchema,
    doc: Option<&InfosetDocument>,
    elem: &InfosetElement,
    path: &crate::types::InfosetPath,
    vmap: Option<&crate::expr::variables::VariableMap>,
) -> DFDLResult<usize> {
    measure_element_content_bits_with_cache(schema, doc, elem, path, vmap, None)
}

/// Memoized version of [`measure_element_content_bits`] that avoids quadratic re-measurement
/// on nested length-prefixed containers.
pub fn measure_element_content_bits_with_cache(
    schema: &CompiledSchema,
    doc: Option<&InfosetDocument>,
    elem: &InfosetElement,
    path: &crate::types::InfosetPath,
    vmap: Option<&crate::expr::variables::VariableMap>,
    cache: Option<&core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>>,
) -> DFDLResult<usize> {
    let term = schema.find_term_by_path(path).or_else(|| {
        schema.find_term_by_name(&elem.name.local_name).and_then(|id| schema.get_term(id))
    }).ok_or_else(|| {
        DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Term not found for measurement")
    })?;

    let cache_key = (elem as *const InfosetElement as usize, term.id.0);
    if let Some(c) = cache {
        if let Some(&bits) = c.borrow().get(&cache_key) {
            return Ok(bits);
        }
    }

    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(sink, term.properties.bit_order, term.properties.byte_order);
    let mut unparser = UnparserEngine::new(schema, &mut writer);
    unparser.measuring_length = true;
    if let Some(vm) = vmap {
        unparser.active_variable_map = Some(vm.clone());
    }
    if let Some(c) = cache {
        *unparser.content_length_cache.borrow_mut() = c.borrow().clone();
    }
    unparser.doc = doc;
    unparser.base_path = path.clone();
    unparser.current_path = path.clone();

    if let TermKind::Element(ref el) = term.kind {
        match el.type_ir {
            crate::schema::ir::CompiledType::Complex(child_id) => {
                unparser.unparse_term(child_id, elem)?;
            }
            crate::schema::ir::CompiledType::Simple(_) => {
                if let ElementState::Value(ref val) = elem.state {
                    unparser.unparse_simple_value(val, &term.properties)?;
                }
            }
        }
    }
    if let Some(c) = cache {
        let mut guard = c.borrow_mut();
        for (&k, &v) in unparser.content_length_cache.borrow().iter() {
            guard.insert(k, v);
        }
    }
    drop(unparser);
    let measured = writer.position().0;
    if let Some(c) = cache {
        c.borrow_mut().insert(cache_key, measured);
    }
    Ok(measured)
}
