//! XPath 2.0 string functions (`fn:concat`, `fn:substring`, `fn:contains`, etc.).
//!
//! # Purpose and Architecture
//!
//! Implements the standard XPath 2.0 string-manipulation and comparison functions in `#![no_std]`
//! (`alloc`) for DFDL expressions. Dispatched from `crate::functions::xpath::eval`
//! after namespace classification and static arity validation (`builtin_fn_arity`); `fn:string()`
//! is handled directly in the parent module.
//!
//! Supported functions:
//! - Concatenation & length: `fn:concat`, `fn:string-length` (0-arg context or 1-arg explicit).
//! - Slicing: `fn:substring`, `fn:substring-before`, `fn:substring-after`.
//! - Predicates & case mapping: `fn:contains`, `fn:starts-with`, `fn:ends-with`, `fn:upper-case`,
//!   `fn:lower-case`.
//! - Collation comparison: `fn:compare`.
//!
//! # Key Invariants
//!
//! - **Character vs. UTF-8 byte indexing**: `fn:string-length` and `fn:substring` measure lengths
//!   and 1-based character offsets over Unicode scalar values (`str::chars()`), whereas
//!   `fn:substring-before`, `fn:substring-after`, `fn:contains`, `fn:starts-with`, and
//!   `fn:ends-with` perform exact UTF-8 substring matching.
//! - **XPath 1-based `fn:substring` rounding**: Start positions and lengths are rounded via
//!   XPath `fn:round` (half toward `+∞`), with positions `< 1` clamped to `1` so portions before
//!   index `1` reduce the effective window rather than shifting it.
//! - **Codepoint collation**: `fn:compare` orders strings by Unicode scalar codepoint (`str::cmp`)
//!   and returns `-1`, `0`, or `1` as `DfdlValue::Int`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath Functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (String & Numeric Function Semantics)
//! - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::super::shared::resolve_zero_arg_context_str;
use super::super::FnCallCtx;
use crate::context::ExprContext;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};

/// Rounds `v` according to XPath 2.0 `fn:round` (half toward `+∞`) in `#![no_std]`.
///
/// Used by `fn:substring` to round start positions and lengths before converting 1-based
/// XPath character offsets into 0-based slice indices.
///
/// # Arguments
///
/// - `v`: Finite or non-finite `f64` position or length value.
///
/// # Returns
///
/// The rounded `f64` integer value. Preserves `NaN`, `±INF`, `±0.0`, and values with
/// `|v| >= 2^52` (`4_503_599_627_370_496.0`), which have no fractional bits in IEEE 754 binary64.
/// Half-way ties resolve toward `+∞` (e.g., `1.5 -> 2.0`, `-1.5 -> -1.0`, `-0.5 -> -0.0`).
///
/// # Normative References
///
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
#[inline]
fn xpath_round(v: f64) -> f64 {
    // Non-finite values, zeros, and |v| >= 2^52 are already exact or cannot be cast safely to `i64`.
    if !v.is_finite() || v == 0.0 || v.abs() >= 4_503_599_627_370_496.0 {
        return v;
    }
    // Truncate toward zero to isolate the signed fractional remainder in `(-1.0, 1.0)`.
    let trunc = (v as i64) as f64;
    let frac = v - trunc;
    if v >= 0.0 {
        // Positive ties (`frac == 0.5`) round away from zero toward `+∞`.
        if frac >= 0.5 {
            trunc + 1.0
        } else {
            trunc
        }
    } else if frac < -0.5 {
        // Negative values strictly below `-0.5` round down; exact `-0.5` rounds toward `+∞` (`trunc`).
        trunc - 1.0
    } else {
        trunc
    }
}

/// Coerces a `DfdlValue` numeric or numeric-string operand to `f64` for `fn:substring`.
///
/// XPath `fn:substring` accepts `xs:double` (or values promotable to numeric) for its `start`
/// and optional `length` parameters.
///
/// # Arguments
///
/// - `val`: Evaluated `DfdlValue` operand to convert.
///
/// # Returns
///
/// `Some(f64)` for numeric `DfdlValue` variants and whitespace-trimmed `Decimal`/`String` values
/// that parse as IEEE 754 `f64`; `None` for non-numeric variants (such as `Boolean`, dates, or
/// unparseable strings).
fn dfdl_value_to_f64_opt(val: &DfdlValue) -> Option<f64> {
    match val {
        // Floating-point inputs convert directly or widen cleanly to `f64`.
        DfdlValue::Double(d) => Some(*d),
        DfdlValue::Float(f) => Some(*f as f64),
        // Signed and unsigned integer variants convert to `f64` (exact up to 2^53).
        DfdlValue::Int(n) => Some(*n as f64),
        DfdlValue::Long(n) => Some(*n as f64),
        DfdlValue::Short(n) => Some(*n as f64),
        DfdlValue::Byte(n) => Some(*n as f64),
        DfdlValue::UnsignedLong(n) => Some(*n as f64),
        DfdlValue::UnsignedInt(n) => Some(*n as f64),
        DfdlValue::UnsignedShort(n) => Some(*n as f64),
        DfdlValue::UnsignedByte(n) => Some(*n as f64),
        // Lexical decimals and untyped strings are trimmed and parsed as `f64`.
        DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim().parse::<f64>().ok(),
        // Non-numeric variants (e.g., `Boolean`, `HexBinary`, temporal types) fail type coercion.
        _ => None,
    }
}

/// Evaluates an XPath 2.0 string function in the `fn:` namespace.
///
/// Dispatches on `call.name.local_name` across `concat`, `string-length`, `substring`,
/// `substring-before`, `substring-after`, `contains`, `starts-with`, `ends-with`, `upper-case`,
/// `lower-case`, and `compare`. Unknown names return `None` for fallback dispatch.
///
/// # Arguments
///
/// - `call`: Invocation metadata (`FnCallCtx`) carrying the local function name.
/// - `args`: Evaluated argument slice in call order.
/// - `ctx`: Expression evaluation context used by zero-argument `fn:string-length()` to resolve
///   the implicit context item string value.
///
/// # Returns
///
/// - `None` if `call.name.local_name` is not handled by this string submodule.
/// - `Some(Ok(DfdlValue))` containing a `String`, `Long` (`string-length`), `Boolean`
///   (`contains`/`starts-with`/`ends-with`), or `Int` (`compare`).
/// - `Some(Err(DFDLError))` on invalid argument counts, non-numeric substring bounds, or missing
///   context items.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` if `fn:concat` receives fewer than 2 arguments or a required
///   positional argument is missing.
/// - `DFDLErrorKind::TypeError` if `fn:substring` start or length cannot be coerced to `f64`.
/// - `DFDLErrorKind::ExpressionError` if zero-argument `fn:string-length()` has no context item.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    // Wrap arm evaluation in `DFDLResult<Option<DfdlValue>>` so `?` propagates errors cleanly
    // before `.transpose()` adapts the result to `Option<DFDLResult<DfdlValue>>`.
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            // `fn:concat($arg1, $arg2, ...)`: joins 2+ stringified arguments in order.
            "concat" => {
                // XPath 2.0 requires at least two parameters for `fn:concat`.
                if args.len() < 2 {
                    return Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: fn:concat requires at least 2 arguments",
                    ));
                }
                /// Maximum string output byte length for `fn:concat` to prevent exponential DoS (`AUD-H06`).
                const MAX_CONCAT_BYTES: usize = 16 * 1024 * 1024;
                use core::fmt::Write;
                let mut res = String::new();
                // Preserve `.0` on finite whole `Float`s for Apache Daffodil TDML compatibility (`Functions.tdml::concat_03`).
                for arg in args {
                    match arg {
                        DfdlValue::Float(f) if f.is_finite() => {
                            let tmp = format!("{}", f);
                            let dot_zero: usize = if tmp.contains(['.', 'e', 'E']) { 0 } else { 2 };
                            let extra = tmp.len().saturating_add(dot_zero);
                            if res.len().saturating_add(extra) > MAX_CONCAT_BYTES {
                                return Err(DFDLError::limit_static(dfdl_types::LimitKind::ExpressionWork,
                                    "Implementation Limit: fn:concat result exceeds maximum length (16 MiB)",
                                ));
                            }
                            res.try_reserve(extra).map_err(|_| {
                                DFDLError::limit_static(
                                    dfdl_types::LimitKind::OutOfMemory,
                                    "Implementation Limit: fn:concat allocation failed",
                                )
                            })?;
                            res.push_str(&tmp);
                            if !tmp.contains(['.', 'e', 'E']) {
                                res.push_str(".0");
                            }
                        }
                        _ => {
                            let tmp = format!("{}", arg);
                            if res.len().saturating_add(tmp.len()) > MAX_CONCAT_BYTES {
                                return Err(DFDLError::limit_static(dfdl_types::LimitKind::ExpressionWork,
                                    "Implementation Limit: fn:concat result exceeds maximum length (16 MiB)",
                                ));
                            }
                            res.try_reserve(tmp.len()).map_err(|_| {
                                DFDLError::limit_static(
                                    dfdl_types::LimitKind::OutOfMemory,
                                    "Implementation Limit: fn:concat allocation failed",
                                )
                            })?;
                            let _ = write!(res, "{}", tmp);
                        }
                    }
                }
                // Charge proportional work for large concatenated payloads (`AUD-H06`).
                if res.len() >= 1024 {
                    ctx.charge_work_n(res.len() / 64)?;
                }
                Ok(DfdlValue::String(res))
            }
            // `fn:string-length([$arg])`: counts Unicode scalar values (`char`s), not UTF-8 bytes.
            "string-length" => {
                let s = if args.is_empty() {
                    // Zero-argument form inspects the current infoset context item.
                    resolve_zero_arg_context_str(ctx)?
                } else {
                    require_string_arg(get_checked(args, 0)?, "fn:string-length")?.to_string()
                };
                Ok(DfdlValue::Long(s.chars().count() as i64))
            }
            // `fn:substring($source, $startingLoc[, $length])`: 1-based Unicode character slice.
            "substring" => {
                let str_arg = get_checked(args, 0)?;
                let s = require_string_arg(str_arg, "fn:substring")?;
                let start_arg = get_checked(args, 1)?;
                let len_arg = args.get(2);

                // Validate numeric types BEFORE any empty-source early return (XPath 2.0 §7.4.3).
                let start_f64 = if matches!(start_arg, DfdlValue::String(_)) {
                    None
                } else {
                    dfdl_value_to_f64_opt(start_arg)
                }
                .ok_or_else(|| {
                    DFDLError::type_error_static(
                        dfdl_types::TypeErrorKind::IncompatibleOperands,
                        "Type Error: fn:substring start position must be numeric",
                    )
                })?;
                if let Some(la) = len_arg {
                    if matches!(la, DfdlValue::String(_)) || dfdl_value_to_f64_opt(la).is_none() {
                        return Err(DFDLError::type_error_static(
                            dfdl_types::TypeErrorKind::IncompatibleOperands,
                            "Type Error: fn:substring length must be numeric",
                        ));
                    }
                }

                // Materialize Unicode scalar characters once so 1-based indices map to `chars[idx]`.
                let chars: Vec<char> = s.chars().collect();
                let char_count = chars.len();
                // Empty source strings always yield `""` after argument type checks succeed.
                if char_count == 0 {
                    return Ok(Some(DfdlValue::String(String::new())));
                }
                let r_start = xpath_round(start_f64);
                // `NaN` or `+INF` start positions never intersect finite character positions `[1..N]`.
                if r_start.is_nan() || r_start == f64::INFINITY {
                    return Ok(Some(DfdlValue::String(String::new())));
                }

                // Exclusive upper bound in 1-based coordinates is `char_count + 1`.
                let max_end = (char_count.saturating_add(1)) as f64;
                // Clamp starts below `1.0` (including `-INF`) to `1.0`; note `r_start` itself is kept
                // un-clamped for computing `r_start + r_len` per XPath 2.0 rules.
                let eff_start = if r_start < 1.0 { 1.0 } else { r_start };
                let eff_end = if let Some(la) = len_arg {
                    let len_f64 = dfdl_value_to_f64_opt(la).ok_or_else(|| {
                        DFDLError::type_error_static(
                            dfdl_types::TypeErrorKind::IncompatibleOperands,
                            "Type Error: fn:substring length must be numeric",
                        )
                    })?;
                    let r_len = xpath_round(len_f64);
                    // Non-positive or `NaN` lengths select zero characters.
                    if r_len.is_nan() || r_len <= 0.0 {
                        return Ok(Some(DfdlValue::String(String::new())));
                    }
                    // Compute exclusive 1-based end; `NaN` (e.g. `-INF + +INF`) or `<= 1.0` selects nothing.
                    let r_end = r_start + r_len;
                    if r_end.is_nan() || r_end <= 1.0 {
                        return Ok(Some(DfdlValue::String(String::new())));
                    }
                    r_end.min(max_end)
                } else {
                    // Two-argument form runs through the end of `$source`.
                    max_end
                };

                // Empty or past-the-end window returns `""`.
                if eff_start >= max_end || eff_end <= eff_start {
                    return Ok(Some(DfdlValue::String(String::new())));
                }
                // Convert 1-based inclusive `[eff_start, eff_end)` to 0-based `Vec<char>` indices.
                let start_idx = (eff_start as usize).saturating_sub(1);
                let end_idx = (eff_end as usize).saturating_sub(1);
                let sub: String = chars
                    .get(start_idx..end_idx)
                    .map(|slice| slice.iter().collect())
                    .unwrap_or_default();
                Ok(DfdlValue::String(sub))
            }
            // `fn:substring-before($arg1, $arg2)`: prefix before first occurrence of `$arg2`.
            "substring-before" => {
                let s1 = require_string_arg(get_checked(args, 0)?, "fn:substring-before")?;
                let s2 = require_string_arg(get_checked(args, 1)?, "fn:substring-before")?;
                if s2.is_empty() {
                    return Ok(Some(DfdlValue::String(String::new())));
                }
                if let Some(pos) = s1.find(s2) {
                    Ok(DfdlValue::String(s1.get(..pos).unwrap_or("").to_string()))
                } else {
                    Ok(DfdlValue::String(String::new()))
                }
            }
            // `fn:substring-after($arg1, $arg2)`: suffix after first occurrence of `$arg2`.
            "substring-after" => {
                let s1 = require_string_arg(get_checked(args, 0)?, "fn:substring-after")?;
                let s2 = require_string_arg(get_checked(args, 1)?, "fn:substring-after")?;
                if s2.is_empty() {
                    return Ok(Some(DfdlValue::String(s1.to_string())));
                }
                if let Some(pos) = s1.find(s2) {
                    let after_pos = pos.saturating_add(s2.len());
                    Ok(DfdlValue::String(
                        s1.get(after_pos..).unwrap_or("").to_string(),
                    ))
                } else {
                    Ok(DfdlValue::String(String::new()))
                }
            }
            // `fn:contains($arg1, $arg2)`: true iff `$arg2` occurs as a substring of `$arg1`.
            "contains" => {
                let s1 = require_string_arg(get_checked(args, 0)?, "fn:contains")?;
                let s2 = require_string_arg(get_checked(args, 1)?, "fn:contains")?;
                Ok(DfdlValue::Boolean(s1.contains(s2)))
            }
            // `fn:starts-with($arg1, $arg2)`: true iff `$arg1` begins with `$arg2`.
            "starts-with" => {
                let s1 = require_string_arg(get_checked(args, 0)?, "fn:starts-with")?;
                let s2 = require_string_arg(get_checked(args, 1)?, "fn:starts-with")?;
                Ok(DfdlValue::Boolean(s1.starts_with(s2)))
            }
            // `fn:ends-with($arg1, $arg2)`: true iff `$arg1` ends with `$arg2`.
            "ends-with" => {
                let s1 = require_string_arg(get_checked(args, 0)?, "fn:ends-with")?;
                let s2 = require_string_arg(get_checked(args, 1)?, "fn:ends-with")?;
                Ok(DfdlValue::Boolean(s1.ends_with(s2)))
            }
            // `fn:upper-case($arg)`: full Unicode uppercase mapping via `str::to_uppercase`.
            "upper-case" => {
                let s = require_string_arg(get_checked(args, 0)?, "fn:upper-case")?;
                Ok(DfdlValue::String(s.to_uppercase()))
            }
            // `fn:lower-case($arg)`: full Unicode lowercase mapping via `str::to_lowercase`.
            "lower-case" => {
                let s = require_string_arg(get_checked(args, 0)?, "fn:lower-case")?;
                Ok(DfdlValue::String(s.to_lowercase()))
            }
            // `fn:compare($comparand1, $comparand2)`: Unicode codepoint ordering returning `-1`, `0`, or `1`.
            "compare" => {
                let s1 = require_string_arg(get_checked(args, 0)?, "fn:compare")?;
                let s2 = require_string_arg(get_checked(args, 1)?, "fn:compare")?;
                let cmp = match s1.cmp(s2) {
                    core::cmp::Ordering::Less => -1,
                    core::cmp::Ordering::Equal => 0,
                    core::cmp::Ordering::Greater => 1,
                };
                Ok(DfdlValue::Int(cmp))
            }
            // Signal to `xpath::eval` that this function name belongs to another submodule.
            _ => return Ok(None),
        };
        // Wrap successful result as handled (`Some`) while keeping errors propagated via `?`.
        arm_res.map(Some)
    };
    // Flip `DFDLResult<Option<DfdlValue>>` into the `Option<DFDLResult<DfdlValue>>` dispatch contract.
    inner().transpose()
}

/// Enforces that an XPath string-function argument is strictly `xs:string` (DFDL §18.3).
fn require_string_arg<'a>(val: &'a DfdlValue, fn_name: &str) -> DFDLResult<&'a str> {
    match val {
        DfdlValue::String(s) => Ok(s.as_str()),
        _ => Err(DFDLError::type_error(
            dfdl_types::TypeErrorKind::ArityMismatch,
            &format!("Type Error: {} argument must be xs:string", fn_name),
        )),
    }
}
