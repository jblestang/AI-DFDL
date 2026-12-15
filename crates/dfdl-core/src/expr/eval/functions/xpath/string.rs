//! XPath 2.0 string functions (`fn:concat`, `fn:substring`, `fn:contains`, etc.).
//!
//! Normative reference: [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::super::shared::resolve_zero_arg_context_str;
use super::super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Rounds `v` according to XPath 2.0 `fn:round` (half toward `+∞`) in `#![no_std]`.
#[inline]
fn xpath_round(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 || v.abs() >= 4_503_599_627_370_496.0 {
        return v;
    }
    let trunc = (v as i64) as f64;
    let frac = v - trunc;
    if v >= 0.0 {
        if frac >= 0.5 {
            trunc + 1.0
        } else {
            trunc
        }
    } else if frac < -0.5 {
        trunc - 1.0
    } else {
        trunc
    }
}

fn dfdl_value_to_f64_opt(val: &DfdlValue) -> Option<f64> {
    match val {
        DfdlValue::Double(d) => Some(*d),
        DfdlValue::Float(f) => Some(*f as f64),
        DfdlValue::Int(n) => Some(*n as f64),
        DfdlValue::Long(n) => Some(*n as f64),
        DfdlValue::Short(n) => Some(*n as f64),
        DfdlValue::Byte(n) => Some(*n as f64),
        DfdlValue::UnsignedLong(n) => Some(*n as f64),
        DfdlValue::UnsignedInt(n) => Some(*n as f64),
        DfdlValue::UnsignedShort(n) => Some(*n as f64),
        DfdlValue::UnsignedByte(n) => Some(*n as f64),
        DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            "concat" => {
                if args.len() < 2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: fn:concat requires at least 2 arguments",
                    ));
                }
                use core::fmt::Write;
                let mut res = String::new();
                for arg in args {
                    match arg {
                        DfdlValue::Float(f) if f.is_finite() => {
                            let tmp = format!("{}", f);
                            res.push_str(&tmp);
                            if !tmp.contains(['.', 'e', 'E']) {
                                res.push_str(".0");
                            }
                        }
                        _ => {
                            let _ = write!(res, "{}", arg);
                        }
                    }
                }
                Ok(DfdlValue::String(res))
            }
            "string-length" => {
                let s = if args.is_empty() {
                    resolve_zero_arg_context_str(ctx)?
                } else {
                    let arg = get_checked(args, 0)?;
                    format!("{}", arg)
                };
                Ok(DfdlValue::Long(s.chars().count() as i64))
            }
            "substring" => {
                let str_arg = get_checked(args, 0)?;
                let start_arg = get_checked(args, 1)?;
                let len_arg = args.get(2);

                let s = format!("{}", str_arg);
                let chars: Vec<char> = s.chars().collect();
                let char_count = chars.len();
                if char_count == 0 {
                    return Ok(Some(DfdlValue::String(String::new())));
                }

                let start_f64 = dfdl_value_to_f64_opt(start_arg).ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::TypeError,
                        "Type Error: fn:substring start position must be numeric",
                    )
                })?;
                let r_start = xpath_round(start_f64);
                if r_start.is_nan() || r_start == f64::INFINITY {
                    return Ok(Some(DfdlValue::String(String::new())));
                }

                let max_end = (char_count.saturating_add(1)) as f64;
                let eff_start = if r_start < 1.0 { 1.0 } else { r_start };
                let eff_end = if let Some(la) = len_arg {
                    let len_f64 = dfdl_value_to_f64_opt(la).ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::TypeError,
                            "Type Error: fn:substring length must be numeric",
                        )
                    })?;
                    let r_len = xpath_round(len_f64);
                    if r_len.is_nan() || r_len <= 0.0 {
                        return Ok(Some(DfdlValue::String(String::new())));
                    }
                    let r_end = r_start + r_len;
                    if r_end.is_nan() || r_end <= 1.0 {
                        return Ok(Some(DfdlValue::String(String::new())));
                    }
                    r_end.min(max_end)
                } else {
                    max_end
                };

                if eff_start >= max_end || eff_end <= eff_start {
                    return Ok(Some(DfdlValue::String(String::new())));
                }
                let start_idx = (eff_start as usize).saturating_sub(1);
                let end_idx = (eff_end as usize).saturating_sub(1);
                let sub: String = chars
                    .get(start_idx..end_idx)
                    .map(|slice| slice.iter().collect())
                    .unwrap_or_default();
                Ok(DfdlValue::String(sub))
            }
            "substring-before" => {
                let s1 = format!("{}", get_checked(args, 0)?);
                let s2 = format!("{}", get_checked(args, 1)?);
                if s2.is_empty() {
                    return Ok(Some(DfdlValue::String(String::new())));
                }
                if let Some(pos) = s1.find(&s2) {
                    Ok(DfdlValue::String(s1.get(..pos).unwrap_or("").to_string()))
                } else {
                    Ok(DfdlValue::String(String::new()))
                }
            }
            "substring-after" => {
                let s1 = format!("{}", get_checked(args, 0)?);
                let s2 = format!("{}", get_checked(args, 1)?);
                if s2.is_empty() {
                    return Ok(Some(DfdlValue::String(s1)));
                }
                if let Some(pos) = s1.find(&s2) {
                    let after_pos = pos.saturating_add(s2.len());
                    Ok(DfdlValue::String(
                        s1.get(after_pos..).unwrap_or("").to_string(),
                    ))
                } else {
                    Ok(DfdlValue::String(String::new()))
                }
            }
            "contains" => {
                let s1 = format!("{}", get_checked(args, 0)?);
                let s2 = format!("{}", get_checked(args, 1)?);
                Ok(DfdlValue::Boolean(s1.contains(&s2)))
            }
            "starts-with" => {
                let s1 = format!("{}", get_checked(args, 0)?);
                let s2 = format!("{}", get_checked(args, 1)?);
                Ok(DfdlValue::Boolean(s1.starts_with(&s2)))
            }
            "ends-with" => {
                let s1 = format!("{}", get_checked(args, 0)?);
                let s2 = format!("{}", get_checked(args, 1)?);
                Ok(DfdlValue::Boolean(s1.ends_with(&s2)))
            }
            "upper-case" => {
                let s = format!("{}", get_checked(args, 0)?);
                Ok(DfdlValue::String(s.to_uppercase()))
            }
            "lower-case" => {
                let s = format!("{}", get_checked(args, 0)?);
                Ok(DfdlValue::String(s.to_lowercase()))
            }
            "compare" => {
                let s1 = format!("{}", get_checked(args, 0)?);
                let s2 = format!("{}", get_checked(args, 1)?);
                let cmp = match s1.cmp(&s2) {
                    core::cmp::Ordering::Less => -1,
                    core::cmp::Ordering::Equal => 0,
                    core::cmp::Ordering::Greater => 1,
                };
                Ok(DfdlValue::Int(cmp))
            }
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
