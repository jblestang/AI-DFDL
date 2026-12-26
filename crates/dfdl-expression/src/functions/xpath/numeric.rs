//! XPath 2.0 numeric functions (`fn:abs`, `fn:ceiling`, `fn:floor`, `fn:round`, `fn:round-half-to-even`).
//!
//! # Purpose and Architecture
//!
//! Implements the five standard XPath 2.0 numeric rounding and magnitude functions in `#![no_std]`
//! (`alloc`) for DFDL expression evaluation. Invoked by `crate::functions::xpath::eval`
//! after namespace resolution and static arity validation (`builtin_fn_arity`).
//!
//! - `fn:abs`, `fn:ceiling`, `fn:floor`, and `fn:round` are evaluated inline using type-preserving
//!   integer/float dispatch and arbitrary-precision lexical decimal helpers from
//!   `crate::helpers`.
//! - `fn:round-half-to-even` delegates to `super::super::shared::eval_round_half_to_even` so its
//!   precision-aware banker's rounding stays identical to `dfdlx:roundHalfToEven`.
//!
//! # Key Invariants
//!
//! - **Static type check**: Non-numeric inputs to `fn:abs`, `fn:ceiling`, `fn:floor`, and `fn:round`
//!   fail with `DFDLErrorKind::SchemaDefinition`.
//! - **Signed-minimum widening on `fn:abs`**: Because two's-complement `i8::MIN`, `i16::MIN`,
//!   `i32::MIN`, and `i64::MIN` have no positive representation in the same bit width, `fn:abs`
//!   widens one step (`Byte`/`Short` -> `Int`, `Int` -> `Long`, `Long` -> `Decimal`) via
//!   `checked_abs()` instead of overflowing or wrapping.
//! - **DFDL `NaN` rejection**: Unlike raw XPath 2.0, DFDL treats `NaN` passed to `fn:ceiling`,
//!   `fn:floor`, or `fn:round` as a runtime processing error tagged with `call.proc_kind` (`Parse`
//!   or `Unparse`) and formatted with `call.proc_pfx`. In contrast, `±INF` and `±0.0` remain valid
//!   and follow XPath 2.0 sign-preservation rules (for example, `fn:ceiling(-0.5)` and
//!   `fn:round(-0.5)` produce `-0.0`).
//! - **Arbitrary-precision `xs:decimal`**: `Decimal` operands are represented as lexical strings
//!   and processed without converting through `f64`, preventing IEEE 754 binary rounding drift and
//!   preserving trailing scale digits where applicable.
//! - **Exact integer pass-through**: Integer types (`Byte`, `Short`, `Int`, `Long`, and unsigned
//!   variants) already represent exact integers and pass through `ceiling`, `floor`, and `round`
//!   unchanged.
//!
//! # Function Summary
//!
//! - `fn:abs($arg)`: Returns `|$arg|`, widening signed two's-complement minima when needed.
//! - `fn:ceiling($arg)`: Returns the smallest integer `>= $arg` (toward `+∞`).
//! - `fn:floor($arg)`: Returns the largest integer `<= $arg` (toward `-∞`).
//! - `fn:round($arg)`: Returns the nearest integer, resolving half-way ties toward `+∞`.
//! - `fn:round-half-to-even($arg[, $precision])`: Banker's rounding delegated to `shared`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath Functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Numeric Rounding & Math Semantics)
//! - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)

extern crate alloc;
use alloc::format;
use alloc::string::ToString;

use super::super::shared::eval_round_half_to_even;
use super::super::FnCallCtx;
use crate::helpers::*;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};

/// Evaluates an XPath 2.0 numeric function in the `fn:` namespace.
///
/// Dispatches on `call.name.local_name` across `abs`, `ceiling`, `floor`, `round`, and
/// `round-half-to-even`. Unknown function names return `None` so the parent dispatcher can route
/// to other XPath subgroups (string or calendar functions).
///
/// # Arguments
///
/// - `call`: Invocation metadata (`FnCallCtx`) providing the local function name and the active
///   processing phase (`proc_kind`, `proc_pfx`) used to tag runtime errors.
/// - `args`: Evaluated argument slice. Callers must ensure arity has been checked (`1` argument
///   for `abs`/`ceiling`/`floor`/`round`; `1` or `2` arguments for `round-half-to-even`), though
///   `get_checked` still guards against out-of-bounds indexing.
///
/// # Returns
///
/// - `None` if `call.name.local_name` is not one of the five XPath numeric functions.
/// - `Some(Ok(DfdlValue))` containing the numeric result, preserving the input variant except
///   when `fn:abs` widens a signed two's-complement minimum (`i8::MIN`, `i16::MIN`, `i32::MIN`,
///   `i64::MIN`).
/// - `Some(Err(DFDLError))` on invalid argument types or runtime evaluation failures.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` if `args[0]` is non-numeric (or missing when accessed via
///   `get_checked`), or if `eval_round_half_to_even` rejects the argument types/arity.
/// - `call.proc_kind` (`Parse` or `Unparse`) if `fn:ceiling`, `fn:floor`, or `fn:round` receives
///   an IEEE 754 `NaN` (`Float`/`Double`) or an unparseable `DfdlValue::Decimal` string.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    // Capture phase error kind and human-readable prefix once for all runtime error paths.
    let (proc_kind, proc_pfx) = (call.proc_kind, call.proc_pfx);
    // Wrap evaluation in a `DFDLResult<Option<DfdlValue>>` closure so `?` handles errors cleanly
    // before `.transpose()` converts to `Option<DFDLResult<DfdlValue>>` for the dispatcher.
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            // `fn:abs($arg)`: magnitude preserving numeric subtype (widening signed MIN values).
            "abs" => {
                // Extract the single required operand (defensive bounds check in addition to upstream arity).
                let num_arg = get_checked(args, 0)?;
                // Reject non-numeric values (strings, booleans, dates, hexBinary) statically.
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::sde(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        &format!(
                            "Schema Definition Error: Argument to fn:abs must be numeric, got {}",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    // `i32::MIN` cannot fit in `i32`; widen to `xs:long` (`i64`) on overflow.
                    DfdlValue::Int(n) => Ok(n
                        .checked_abs()
                        .map_or_else(|| DfdlValue::Long(i64::from(*n).abs()), DfdlValue::Int)),
                    // `i64::MIN` exceeds signed 64-bit range; widen to arbitrary-precision `xs:decimal`.
                    DfdlValue::Long(n) => Ok(n.checked_abs().map_or_else(
                        || DfdlValue::Decimal(format!("{}", i128::from(*n).abs())),
                        DfdlValue::Long,
                    )),
                    // `i16::MIN` widens to `xs:int` (`i32`) so `-(-32768)` remains exact.
                    DfdlValue::Short(n) => Ok(n
                        .checked_abs()
                        .map_or_else(|| DfdlValue::Int(i32::from(*n).abs()), DfdlValue::Short)),
                    // `i8::MIN` widens to `xs:int` (`i32`) so `-(-128)` remains exact.
                    DfdlValue::Byte(n) => Ok(n
                        .checked_abs()
                        .map_or_else(|| DfdlValue::Int(i32::from(*n).abs()), DfdlValue::Byte)),
                    // Strip any leading '-' lexically to preserve arbitrary decimal precision and scale.
                    DfdlValue::Decimal(s) => {
                        // Trim surrounding whitespace before stripping `-` so `" -12.30 "` -> `"12.30"`.
                        let stripped = s.trim().strip_prefix('-').unwrap_or(s.trim());
                        Ok(DfdlValue::Decimal(stripped.to_string()))
                    }
                    // IEEE 754 `abs` clears the sign bit (`-0.0` -> `+0.0`, `-INF` -> `+INF`, `NaN` stays `NaN`).
                    DfdlValue::Float(f) => Ok(DfdlValue::Float(f.abs())),
                    DfdlValue::Double(f) => Ok(DfdlValue::Double(f.abs())),
                    // Unsigned integers are already non-negative and return verbatim.
                    _ => Ok(num_arg.clone()),
                }
            }
            // `fn:ceiling($arg)`: smallest integer >= `$arg` (toward `+INF`), preserving `-0.0` in (-1, 0).
            "ceiling" => {
                // Extract the single required operand; missing argument maps to `SchemaDefinition`.
                let num_arg = get_checked(args, 0)?;
                // Enforce numeric argument type at schema-definition level.
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::sde(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        &format!(
                            "Schema Definition Error: Argument must be of numeric type but was {}.",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    // DFDL disallows `NaN` in `fn:ceiling`; delegate finite/infinite `f32` to `xpath_ceil_f32`.
                    DfdlValue::Float(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot ceiling NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Float(xpath_ceil_f32(*f)))
                    }
                    // Reject `f64::NaN`; `xpath_ceil_f64` preserves `±INF` and maps `(-1, -0.0]` to `-0.0`.
                    DfdlValue::Double(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot ceiling NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Double(xpath_ceil_f64(*f)))
                    }
                    // Compute arbitrary-precision ceiling on the lexical decimal representation.
                    DfdlValue::Decimal(s) => {
                        // Malformed lexical decimals raise a phase-specific processing error.
                        let s_out = decimal_ceil(s).ok_or_else(|| {
                            DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Invalid decimal '{}' for ceiling", proc_pfx, s),
                            )
                        })?;
                        Ok(DfdlValue::Decimal(s_out))
                    }
                    // All signed and unsigned integer types are already integral.
                    _ => Ok(num_arg.clone()),
                }
            }
            // `fn:floor($arg)`: largest integer <= `$arg` (toward `-INF`).
            "floor" => {
                // Extract the single required operand; missing argument maps to `SchemaDefinition`.
                let num_arg = get_checked(args, 0)?;
                // Enforce numeric argument type at schema-definition level.
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::sde(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        &format!(
                            "Schema Definition Error: Argument must be of numeric type but was {}.",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    // Reject `f32::NaN`; `xpath_floor_f32` handles `±0.0`, `±INF`, and `|x| >= 2^23`.
                    DfdlValue::Float(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot floor NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Float(xpath_floor_f32(*f)))
                    }
                    // Reject `f64::NaN`; `xpath_floor_f64` handles `±0.0`, `±INF`, and `|x| >= 2^52`.
                    DfdlValue::Double(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot floor NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Double(xpath_floor_f64(*f)))
                    }
                    // Compute arbitrary-precision floor on the lexical decimal string.
                    DfdlValue::Decimal(s) => {
                        // Malformed lexical decimals raise a phase-specific processing error.
                        let s_out = decimal_floor(s).ok_or_else(|| {
                            DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Invalid decimal '{}' for floor", proc_pfx, s),
                            )
                        })?;
                        Ok(DfdlValue::Decimal(s_out))
                    }
                    // Signed and unsigned integer inputs require no fractional rounding.
                    _ => Ok(num_arg.clone()),
                }
            }
            // `fn:round($arg)`: nearest integer with half-way ties resolved toward `+INF` (XPath 2.0 §6.4.4).
            "round" => {
                // Extract the single required operand; missing argument maps to `SchemaDefinition`.
                let num_arg = get_checked(args, 0)?;
                // Reject non-numeric inputs before matching concrete numeric variants.
                if !num_arg.simple_type().is_numeric() {
                    return Err(DFDLError::sde(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        &format!(
                            "Schema Definition Error: Argument to fn:round must be numeric, got {}",
                            num_arg.simple_type().display_name()
                        ),
                    ));
                }
                match num_arg {
                    // Reject `f32::NaN`; `xpath_round_f32` rounds `-0.5` -> `-0.0` and `+0.5` -> `+1.0`.
                    DfdlValue::Float(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot round NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Float(xpath_round_f32(*f)))
                    }
                    // Reject `f64::NaN`; `xpath_round_f64` resolves half-integers toward positive infinity.
                    DfdlValue::Double(f) => {
                        if f.is_nan() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot round NaN", proc_pfx),
                            ));
                        }
                        Ok(DfdlValue::Double(xpath_round_f64(*f)))
                    }
                    // Compute arbitrary-precision half-toward-`+INF` rounding on lexical decimals.
                    DfdlValue::Decimal(s) => {
                        // Malformed lexical decimals raise a phase-specific processing error.
                        let s_out = decimal_round(s).ok_or_else(|| {
                            DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Invalid decimal '{}' for round", proc_pfx, s),
                            )
                        })?;
                        Ok(DfdlValue::Decimal(s_out))
                    }
                    // Integer types are already exact integers and return unchanged.
                    _ => Ok(num_arg.clone()),
                }
            }
            // `fn:round-half-to-even($arg[, $precision])`: shared with `dfdlx:roundHalfToEven`.
            // Optional `$precision` defaults to `0` and supports negative powers of 10.
            "round-half-to-even" => eval_round_half_to_even(args),
            // Signal to `xpath::eval` that this function name belongs to another submodule.
            _ => return Ok(None),
        };
        // Wrap successful arm result as handled (`Some`) while keeping errors propagated via `?`.
        arm_res.map(Some)
    };
    // Flip `DFDLResult<Option<DfdlValue>>` into the `Option<DFDLResult<DfdlValue>>` dispatch contract.
    inner().transpose()
}
