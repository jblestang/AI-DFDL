//! XML Schema constructor and casting functions (`http://www.w3.org/2001/XMLSchema`).
//!
//! Normative reference: [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};

use super::shared::{cast_to_int, eval_hex_binary_cast};
use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::helpers::*;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `xs:*` constructors.
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "string" | "boolean" | "double" | "float" | "decimal" | "integer"
        | "nonNegativeInteger" | "int" | "long" | "short" | "byte" | "unsignedLong"
        | "unsignedInt" | "unsignedShort" | "unsignedByte" | "date" | "time" | "dateTime"
        | "hexBinary" => Some((1, 1)),
        _ => None,
    }
}

#[inline]
fn is_midnight_24h(time_core: &str) -> bool {
    match time_core.strip_prefix("24:00:00") {
        Some("") => true,
        Some(rest) => rest
            .strip_prefix('.')
            .is_some_and(|f| !f.is_empty() && f.bytes().all(|b| b == b'0')),
        None => false,
    }
}

fn normalize_xs_datetime_24h_date(date_part: &str, time_core: &str) -> String {
    if !is_midnight_24h(time_core) {
        return String::from(date_part);
    }
    if let Some((y, m, d)) = parse_date_components(date_part) {
        // XSD 1.0 skips year 0 (`-0001-12-31T24:00:00` -> `0001-01-01`).
        let eff_y = if y < 0 { y.saturating_add(1) } else { y };
        let next_days = crate::kernel::shared::calendar::ymd_to_days(eff_y, m as usize, d)
            .saturating_add(1);
        let (ny_astro, nm, nd) = crate::kernel::shared::calendar::days_to_ymd(next_days);
        let ny_xsd = if ny_astro <= 0 {
            ny_astro.saturating_sub(1)
        } else {
            ny_astro
        };
        if ny_xsd < 0 {
            format!("-{:04}-{:02}-{:02}", ny_xsd.unsigned_abs(), nm, nd)
        } else {
            format!("{:04}-{:02}-{:02}", ny_xsd, nm, nd)
        }
    } else {
        String::from(date_part)
    }
}

/// Evaluates an XML Schema (`xs:` / `xsd:`) constructor function.
pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    let (name, proc_kind, proc_pfx) = (call.name, call.proc_kind, call.proc_pfx);
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match name.local_name.as_str() {
            "double" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Double(d) => Ok(DfdlValue::Double(*d)),
                    DfdlValue::Float(f) => Ok(DfdlValue::Double(*f as f64)),
                    DfdlValue::Int(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Long(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Short(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Byte(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Boolean(b) => Ok(DfdlValue::Double(if *b { 1.0 } else { 0.0 })),
                    DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                        let trimmed = s.trim();
                        let is_dec = matches!(arg, DfdlValue::Decimal(_));
                        let valid_lex = if matches!(trimmed, "NaN" | "INF" | "-INF") {
                            !is_dec
                        } else {
                            !trimmed.is_empty()
                                && !trimmed
                                    .bytes()
                                    .any(|b| b.is_ascii_alphabetic() && b != b'e' && b != b'E')
                        };
                        if !valid_lex {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:double",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                        }
                        let val = trimmed.parse::<f64>().map_err(|_| {
                            DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:double",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed)
                        })?;
                        Ok(DfdlValue::Double(val))
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "cannot convert value to xs:double",
                    )),
                }
            }
            "float" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Float(f) => Ok(DfdlValue::Float(*f)),
                    DfdlValue::Double(f) => Ok(DfdlValue::Float(*f as f32)),
                    DfdlValue::Int(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Long(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Short(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Byte(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Boolean(b) => Ok(DfdlValue::Float(if *b { 1.0 } else { 0.0 })),
                    DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                        let trimmed = s.trim();
                        let is_dec = matches!(arg, DfdlValue::Decimal(_));
                        let valid_lex = if matches!(trimmed, "NaN" | "INF" | "-INF") {
                            !is_dec
                        } else {
                            !trimmed.is_empty()
                                && !trimmed
                                    .bytes()
                                    .any(|b| b.is_ascii_alphabetic() && b != b'e' && b != b'E')
                        };
                        if !valid_lex {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:float",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                        }
                        let val = trimmed.parse::<f32>().map_err(|_| {
                            DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:float",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed)
                        })?;
                        Ok(DfdlValue::Float(val))
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "cannot convert value to xs:float",
                    )),
                }
            }
            "decimal" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Decimal(s) => Ok(DfdlValue::Decimal(s.trim().to_string())),
                    DfdlValue::String(s) => {
                        let trimmed = s.trim();
                        if parse_decimal_lexical(trimmed).is_none() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot convert '{}' to xs:decimal", proc_pfx, s),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                        }
                        Ok(DfdlValue::Decimal(trimmed.to_string()))
                    }
                    DfdlValue::Float(f) if !f.is_finite() => Err(DFDLError::new(
                        proc_kind,
                        &format!("{}: Cannot convert '{}' to xs:decimal", proc_pfx, f),
                    )
                    .with_code(crate::error::DFDLErrorCode::ConversionFailed)),
                    DfdlValue::Double(f) if !f.is_finite() => Err(DFDLError::new(
                        proc_kind,
                        &format!("{}: Cannot convert '{}' to xs:decimal", proc_pfx, f),
                    )
                    .with_code(crate::error::DFDLErrorCode::ConversionFailed)),
                    _ if arg.simple_type().is_numeric() => {
                        let s = format!("{}", arg);
                        if s.contains(['e', 'E']) {
                            let expanded =
                                crate::kernel::shared::rounding::expand_exponent_checked(
                                    &s, 10_000,
                                )
                                .ok_or_else(|| {
                                    DFDLError::new(
                                        proc_kind,
                                        &format!(
                                            "{}: Cannot convert '{}' to xs:decimal",
                                            proc_pfx, s
                                        ),
                                    )
                                    .with_code(crate::error::DFDLErrorCode::ConversionFailed)
                                })?;
                            Ok(DfdlValue::Decimal(expanded))
                        } else {
                            Ok(DfdlValue::Decimal(s))
                        }
                    }
                    DfdlValue::Boolean(b) => {
                        Ok(DfdlValue::Decimal(String::from(if *b { "1" } else { "0" })))
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: cannot convert value to xs:decimal",
                    )),
                }
            }
            "integer" | "nonNegativeInteger" => {
                let target_name = name.local_name.as_str();
                let is_non_neg = target_name == "nonNegativeInteger";
                let arg = get_checked(args, 0)?;
                let raw_str = match arg {
                    DfdlValue::Float(f) => {
                        if !f.is_finite() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot convert '{}' to {}", proc_pfx, f, target_name),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                        }
                        format!("{}", f)
                    }
                    DfdlValue::Double(f) => {
                        if !f.is_finite() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot convert '{}' to {}", proc_pfx, f, target_name),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                        }
                        format!("{}", f)
                    }
                    DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim().to_string(),
                    DfdlValue::Boolean(b) => String::from(if *b { "1" } else { "0" }),
                    _ if arg.simple_type().is_numeric() => format!("{}", arg),
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: cannot convert value to xs:{}",
                                target_name
                            ),
                        ));
                    }
                };
                // Preserve decimal-string truncation for xs:integer (Functions.tdml::integer_constructor_05),
                // while rejecting '.' in xs:nonNegativeInteger string literals.
                if is_non_neg && matches!(arg, DfdlValue::String(_)) && raw_str.contains('.') {
                    return Err(DFDLError::new(
                        proc_kind,
                        &format!(
                            "{}: Cannot convert '{}' to {}",
                            proc_pfx, raw_str, target_name
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                }
                let Some((neg, int_part, _frac_part)) = parse_decimal_lexical(&raw_str) else {
                    return Err(DFDLError::new(
                        proc_kind,
                        &format!(
                            "{}: Cannot convert '{}' to {}",
                            proc_pfx, raw_str, target_name
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                };
                let digits = int_part.trim_start_matches('0');
                let is_zero = digits.is_empty();
                if is_non_neg && neg && !is_zero {
                    return Err(DFDLError::new(
                        proc_kind,
                        &format!(
                            "{}: Cannot convert '{}' to nonNegativeInteger",
                            proc_pfx, raw_str
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                }
                let normalized = if is_zero {
                    String::from("0")
                } else if neg {
                    format!("-{}", digits)
                } else {
                    digits.to_string()
                };
                Ok(DfdlValue::Decimal(normalized))
            }
            "int" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "int", i32, Int, proc_kind, proc_pfx, false)
            }
            "long" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "long", i64, Long, proc_kind, proc_pfx, false)
            }
            "short" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "short", i16, Short, proc_kind, proc_pfx, false)
            }
            "byte" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "byte", i8, Byte, proc_kind, proc_pfx, false)
            }
            "unsignedByte" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedByte",
                    u8,
                    UnsignedByte,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            "unsignedShort" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedShort",
                    u16,
                    UnsignedShort,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            "unsignedInt" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedInt",
                    u32,
                    UnsignedInt,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            "unsignedLong" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedLong",
                    u64,
                    UnsignedLong,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            "string" => {
                let arg = get_checked(args, 0)?;
                Ok(DfdlValue::String(format!("{}", arg)))
            }
            "boolean" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(*b)),
                    DfdlValue::Int(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Long(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Short(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Byte(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Float(f) => Ok(DfdlValue::Boolean(*f != 0.0 && !f.is_nan())),
                    DfdlValue::Double(f) => Ok(DfdlValue::Boolean(*f != 0.0 && !f.is_nan())),
                    DfdlValue::Decimal(_) => Ok(DfdlValue::Boolean(arg.effective_boolean_value())),
                    DfdlValue::String(s) => match s.trim() {
                        "true" | "1" => Ok(DfdlValue::Boolean(true)),
                        "false" | "0" => Ok(DfdlValue::Boolean(false)),
                        _ => {
                            let msg = format!(
                                "Cannot convert '{}' to xs:boolean: Must be one of 0, 1, true, or false",
                                s
                            );
                            Err(DFDLError::new(proc_kind, &msg)
                                .with_code(crate::error::DFDLErrorCode::ConversionFailed))
                        }
                    },
                    _ => Err(DFDLError::new_static(
                        proc_kind,
                        "Cannot convert value to xs:boolean: Must be one of 0, 1, true, or false",
                    )
                    .with_code(crate::error::DFDLErrorCode::ConversionFailed)),
                }
            }
            "hexBinary" => {
                let arg = get_checked(args, 0)?;
                eval_hex_binary_cast(arg, true, proc_kind, proc_pfx)
            }
            "date" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Time(_) => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Casting from xs:time to xs:date can never succeed",
                    )),
                    DfdlValue::Date(s) => Ok(DfdlValue::Date(s.clone())),
                    DfdlValue::DateTime(s) => {
                        let trimmed = s.trim();
                        let (date_part, time_part) = trimmed.split_once('T').ok_or_else(|| {
                            DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Failed to parse xs:date from string: {}",
                                    proc_pfx, s
                                ),
                            )
                        })?;
                        let (t_core, tz) = crate::infoset::value::split_xsd_tz_suffix(time_part);
                        let rolled_date = normalize_xs_datetime_24h_date(date_part, t_core);
                        Ok(DfdlValue::Date(format!("{}{}", rolled_date, tz)))
                    }
                    DfdlValue::String(s) => {
                        let trimmed = s.trim();
                        if crate::infoset::value::is_valid_xsd_date(trimmed) {
                            return Ok(Some(DfdlValue::Date(trimmed.to_string())));
                        }
                        let (core, _tz) = crate::infoset::value::split_xsd_tz_suffix(trimmed);
                        let body = core.strip_prefix('-').unwrap_or(core);
                        if let Some((ym, day_s)) = body.rsplit_once('-') {
                            if let Some((_y_s, m_s)) = ym.rsplit_once('-') {
                                if let (Ok(month), Ok(day)) =
                                    (m_s.parse::<u32>(), day_s.parse::<u32>())
                                {
                                    let max_day = match month {
                                        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                                        4 | 6 | 9 | 11 => 30,
                                        2 => 29,
                                        _ => 31,
                                    };
                                    if (1..=12).contains(&month) && (day == 0 || day > max_day) {
                                        return Err(DFDLError::new(
                                            proc_kind,
                                            &format!(
                                                "{}: XSDate failed to convert \"{}\" to xs:date. DAY_OF_MONTH={}, valid range=1..{}",
                                                proc_pfx, trimmed, day, max_day
                                            ),
                                        ));
                                    }
                                }
                            }
                        }
                        Err(DFDLError::new(
                            proc_kind,
                            &format!(
                                "{}: Failed to parse xs:date from string: {}",
                                proc_pfx, trimmed
                            ),
                        ))
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: cannot convert value to xs:date",
                    )),
                }
            }
            "dateTime" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Time(_) => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Casting from xs:time to xs:dateTime can never succeed",
                        ));
                    }
                    DfdlValue::Date(s) => {
                        let (core, tz) = crate::infoset::value::split_xsd_tz_suffix(s.trim());
                        return Ok(Some(DfdlValue::DateTime(format!(
                            "{}T00:00:00{}",
                            core, tz
                        ))));
                    }
                    DfdlValue::DateTime(s) => return Ok(Some(DfdlValue::DateTime(s.clone()))),
                    DfdlValue::String(_) => {}
                    _ => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: cannot convert value to xs:dateTime",
                        ));
                    }
                }
                let s = format!("{}", arg);
                let trimmed = s.trim();
                if crate::infoset::value::is_valid_xsd_datetime(trimmed) {
                    let (d_part, t_tz) = trimmed.split_once('T').unwrap_or((trimmed, ""));
                    let (t_core, tz) = crate::infoset::value::split_xsd_tz_suffix(t_tz);
                    let normalized = if let Some((hms, frac)) = t_core.split_once('.') {
                        if frac.len() > 3 {
                            let ms = frac.get(..3).unwrap_or(frac);
                            let mut padded = format!("{}T{}.{}", d_part, hms, ms);
                            for _ in 0..frac.len().saturating_sub(3) {
                                padded.push('0');
                            }
                            padded.push_str(tz);
                            padded
                        } else {
                            trimmed.to_string()
                        }
                    } else {
                        trimmed.to_string()
                    };
                    Ok(DfdlValue::DateTime(normalized))
                } else {
                    Err(DFDLError::new(
                        proc_kind,
                        &format!("{}: xs:dateTime from string '{}'", proc_pfx, s),
                    ))
                }
            }
            "time" => {
                let arg = get_checked(args, 0)?;
                match arg {
                    DfdlValue::Date(_) => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Casting from xs:date to xs:time can never succeed",
                    )),
                    DfdlValue::Time(s) => Ok(DfdlValue::Time(s.clone())),
                    DfdlValue::DateTime(s) => {
                        let (_, time_part) = s.trim().split_once('T').ok_or_else(|| {
                            DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Failed to parse xs:time from string: {}",
                                    proc_pfx, s
                                ),
                            )
                        })?;
                        let (t_core, tz) = crate::infoset::value::split_xsd_tz_suffix(time_part);
                        if is_midnight_24h(t_core) {
                            Ok(DfdlValue::Time(format!("00:00:00{}", tz)))
                        } else {
                            Ok(DfdlValue::Time(time_part.to_string()))
                        }
                    }
                    DfdlValue::String(s) => {
                        let trimmed = s.trim();
                        if crate::infoset::value::is_valid_xsd_time(trimmed) {
                            Ok(DfdlValue::Time(trimmed.to_string()))
                        } else {
                            Err(DFDLError::new(
                                proc_kind,
                                &format!(
                                    "{}: Failed to parse xs:time from string: {}",
                                    proc_pfx, trimmed
                                ),
                            ))
                        }
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: cannot convert value to xs:time",
                    )),
                }
            }
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
