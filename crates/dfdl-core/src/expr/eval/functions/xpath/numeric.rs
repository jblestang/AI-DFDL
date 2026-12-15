//! XPath 2.0 numeric functions (`fn:abs`, `fn:ceiling`, `fn:floor`, `fn:round`, `fn:round-half-to-even`).
//!
//! Normative reference: [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

extern crate alloc;
use alloc::format;
use alloc::string::ToString;

use super::super::shared::eval_round_half_to_even;
use super::super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::helpers::*;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    let (proc_kind, proc_pfx) = (call.proc_kind, call.proc_pfx);
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            "abs" => {
                let num_arg = get_checked(args, 0)?;
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Argument to fn:abs must be numeric, got {}",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    DfdlValue::Int(n) => Ok(n
                        .checked_abs()
                        .map_or_else(|| DfdlValue::Long(i64::from(*n).abs()), DfdlValue::Int)),
                    DfdlValue::Long(n) => Ok(n.checked_abs().map_or_else(
                        || DfdlValue::Decimal(format!("{}", i128::from(*n).abs())),
                        DfdlValue::Long,
                    )),
                    DfdlValue::Short(n) => Ok(n
                        .checked_abs()
                        .map_or_else(|| DfdlValue::Int(i32::from(*n).abs()), DfdlValue::Short)),
                    DfdlValue::Byte(n) => Ok(n
                        .checked_abs()
                        .map_or_else(|| DfdlValue::Int(i32::from(*n).abs()), DfdlValue::Byte)),
                    DfdlValue::Decimal(s) => {
                        let stripped = s.trim().strip_prefix('-').unwrap_or(s.trim());
                        Ok(DfdlValue::Decimal(stripped.to_string()))
                    }
                    DfdlValue::Float(f) => Ok(DfdlValue::Float(f.abs())),
                    DfdlValue::Double(f) => Ok(DfdlValue::Double(f.abs())),
                    _ => Ok(num_arg.clone()),
                }
            }
            "ceiling" => {
                let num_arg = get_checked(args, 0)?;
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Argument must be of numeric type but was {}.",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    DfdlValue::Float(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot ceiling NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Float(xpath_ceil_f32(*f)))
                    }
                    DfdlValue::Double(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot ceiling NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Double(xpath_ceil_f64(*f)))
                    }
                    DfdlValue::Decimal(s) => {
                        let s_out = decimal_ceil(s).ok_or_else(|| {
                            DFDLError::new(
                                proc_kind,
                                &format!("{}: Invalid decimal '{}' for ceiling", proc_pfx, s),
                            )
                        })?;
                        Ok(DfdlValue::Decimal(s_out))
                    }
                    _ => Ok(num_arg.clone()),
                }
            }
            "floor" => {
                let num_arg = get_checked(args, 0)?;
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Argument must be of numeric type but was {}.",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    DfdlValue::Float(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot floor NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Float(xpath_floor_f32(*f)))
                    }
                    DfdlValue::Double(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot floor NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Double(xpath_floor_f64(*f)))
                    }
                    DfdlValue::Decimal(s) => {
                        let s_out = decimal_floor(s).ok_or_else(|| {
                            DFDLError::new(
                                proc_kind,
                                &format!("{}: Invalid decimal '{}' for floor", proc_pfx, s),
                            )
                        })?;
                        Ok(DfdlValue::Decimal(s_out))
                    }
                    _ => Ok(num_arg.clone()),
                }
            }
            "round" => {
                let num_arg = get_checked(args, 0)?;
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Argument to fn:round must be numeric, got {}",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    DfdlValue::Float(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot round NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Float(xpath_round_f32(*f)))
                    }
                    DfdlValue::Double(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::new(
                                proc_kind,
                                &format!("{}: Cannot round NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Double(xpath_round_f64(*f)))
                    }
                    DfdlValue::Decimal(s) => {
                        let s_out = decimal_round(s).ok_or_else(|| {
                            DFDLError::new(
                                proc_kind,
                                &format!("{}: Invalid decimal '{}' for round", proc_pfx, s),
                            )
                        })?;
                        Ok(DfdlValue::Decimal(s_out))
                    }
                    _ => Ok(num_arg.clone()),
                }
            }
            "round-half-to-even" => eval_round_half_to_even(args),
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
