//! DFDL extension functions (`http://www.ogf.org/dfdl/dfdl-1.0/extensions` and `daf:`).
//!
//! # Purpose and Architecture
//!
//! Implements non-standard extension functions defined under the OGF DFDL `dfdlx:` namespace and
//! the legacy Apache Daffodil `daf:` namespace. Calls are dispatched here from
//! `eval_fn_call_with_resolved` after user-defined function (UDF) registry lookup and static arity
//! validation via `arity`.
//!
//! # Supported Capabilities
//!
//! - **Bitwise arithmetic**: `bitAnd`, `bitOr`, `bitXor`, `bitNot`, `leftShift`, and `rightShift`
//!   operating on signed (`xs:byte`..`xs:long`) and unsigned (`xs:unsignedByte`..`xs:unsignedLong`)
//!   integer subtypes with strict signedness and shift-width checks.
//! - **Bitstream inspection**: `lookAhead` (non-consuming forward bit reads up to 128 bits within
//!   a 512-bit window) and `currentPosition` (1-based bit or byte position in the active stream).
//! - **IEEE-754 bit reinterpretation**: `doubleFromRawLong` and `doubleToRawLong` converting
//!   losslessly between `xs:long` bit patterns and `xs:double`.
//! - **Rounding & diagnostics**: `roundHalfToEven` (banker's rounding shared with `fn:`) and
//!   `trace` (pass-through evaluation).
//!
//! # Key Invariants
//!
//! - Binary bitwise functions require matching signedness on both operands and normalize results to
//!   `DfdlValue::Long` or `DfdlValue::UnsignedLong`.
//! - Unary `bitNot`, `leftShift`, and `rightShift` preserve the first operand's concrete subtype
//!   bit width (`8`, `16`, `32`, or `64` bits) so wrapping stays within that type's domain.
//! - All `#![no_std]` formatting and error construction avoid `std` dependencies via `alloc`.
//!
//! # Namespaces
//!
//! Both the standard OGF extension namespace (`http://www.ogf.org/dfdl/dfdl-1.0/extensions`,
//! prefix `dfdlx:`) and the legacy Apache Daffodil extension namespace
//! (`urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext`, prefix `daf:`) map to
//! `FnNamespace::Dfdlx` in `namespace.rs` and share this evaluator.
//!
//! # Function Reference
//!
//! - `bitAnd(a, b)`, `bitOr(a, b)`, `bitXor(a, b)`: 2-arg bitwise ops; operands must share
//!   signedness; returns `xs:long` (signed) or `xs:unsignedLong` (unsigned).
//! - `bitNot(a)`: 1-arg bitwise complement preserving `a`'s exact integer subtype width.
//! - `leftShift(a, n)`, `rightShift(a, n)`: 2-arg shifts with `0 <= n < width(a)` (`8`/`16`/`32`/`64`);
//!   `leftShift` is logical; `rightShift` is arithmetic for signed types and logical for unsigned.
//! - `lookAhead(bitOffset, bitSize)`: 2-arg non-consuming bitstream peek; `bitSize <= 128` and
//!   `bitOffset + bitSize <= 512`; returns `xs:unsignedLong` when `<= u64::MAX`, else `xs:decimal`.
//! - `currentPosition(unit?)`: 0- or 1-arg 1-based stream offset in `"bits"` or `"bytes"`
//!   (returns `0` if inactive or 0-arg).
//! - `doubleFromRawLong(bits)` / `doubleToRawLong(num)`: 1-arg IEEE-754 `binary64` bit casts.
//! - `roundHalfToEven(val, precision?)`: 1- or 2-arg half-to-even rounding via `eval_round_half_to_even`.
//! - `trace(val, label?)`: 1- or 2-arg pass-through returning `val`.
//!
//! Normative reference: [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227), [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/).

extern crate alloc;
use alloc::format;

use super::shared::eval_round_half_to_even;
use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::expr::eval::helpers::*;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `dfdlx:*` / `daf:*` functions.
///
/// Used by the function dispatcher prior to `eval` so mismatched argument counts produce a
/// consistent `SchemaDefinition` arity error before evaluating argument conversions.
///
/// # Arguments
///
/// - `local`: Unprefixed local function name in the `dfdlx:` or `daf:` namespace.
///
/// # Returns
///
/// - `Some((min, max))` giving the inclusive accepted argument count range for known functions.
/// - `None` if `local` is not a recognized extension function (causing the caller to report an
///   unsupported-function `SchemaDefinition` error).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
/// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        // Optional unit string ("bits" or "bytes"); 0-arg form yields 0.
        "currentPosition" => Some((0, 1)),
        // Unary bit-manipulation and IEEE-754 raw-bit reinterpretation functions.
        "bitNot" | "doubleFromRawLong" | "doubleToRawLong" => Some((1, 1)),
        // 1 required value argument plus an optional label (`trace`) or precision (`roundHalfToEven`).
        "trace" | "roundHalfToEven" => Some((1, 2)),
        // Strict 2-argument bitstream lookahead and binary bitwise/shift operators.
        "lookAhead" | "bitAnd" | "bitOr" | "bitXor" | "leftShift" | "rightShift" => Some((2, 2)),
        // Unknown local name: let `eval_fn_call_with_resolved` report unsupported function.
        _ => None,
    }
}

/// Evaluates a function in the `dfdlx:` or legacy `daf:` extension namespace.
///
/// Dispatches `call.name.local_name` against pre-evaluated `args` and the ambient `ExprContext`
/// (which supplies `lookahead_fn` and `current_bit_pos` when an active parse or unparse
/// bitstream is available).
///
/// # Arguments
///
/// - `call`: Call metadata carrying the resolved `QName` and active error-kind context.
/// - `args`: Pre-evaluated argument slice whose length has already been checked against `arity`.
/// - `ctx`: Expression evaluation context providing bitstream lookahead and position state.
///
/// # Returns
///
/// - `None` if `call.name.local_name` does not match any supported `dfdlx:`/`daf:` function.
/// - `Some(Ok(value))` containing the evaluated `DfdlValue` on success.
/// - `Some(Err(err))` if argument validation, bounds checks, or bitstream access fails.
///
/// # Errors
///
/// - Returns `DFDLErrorKind::SchemaDefinition` when:
///   - `bitAnd`, `bitOr`, or `bitXor` receive non-integer operands or mismatched signedness.
///   - `bitNot`, `leftShift`, or `rightShift` receive non-integer operands or shift counts outside
///     `[0, bit_width - 1]` for the operand's concrete integer width.
///   - `lookAhead` receives non-integer, negative, or out-of-`usize`-range arguments, has total
///     lookahead distance `bitOffset + bitSize > 512` bits, or has no active `lookahead_fn`.
///   - `currentPosition` receives a unit other than `"bits"` or `"bytes"`.
///   - `doubleFromRawLong` receives a non-integer argument, or `doubleToRawLong` receives a
///     non-numeric argument.
/// - Returns `DFDLErrorKind::ImplementationLimit` when `lookAhead` requests `bitSize > 128` bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
/// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    // Wrap arm evaluation in a closure returning `DFDLResult<Option<DfdlValue>>` so `?` can
    // short-circuit errors inside individual arms while `Ok(None)` maps cleanly to `None` via
    // `.transpose()` for unknown function names.
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            "bitAnd" => {
                // Validate both operands as fixed-width integers and extract `(raw_u64, is_signed)`.
                let (v1, signed1) = validate_bitwise_operand(get_checked(args, 0)?, "bitAnd")?;
                let (v2, signed2) = validate_bitwise_operand(get_checked(args, 1)?, "bitAnd")?;
                // Daffodil forbids mixing signed and unsigned operands in binary bitwise ops.
                if signed1 != signed2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Arguments to dfdlx:bitAnd must match in signedness",
                    ));
                }
                // Compute 64-bit bitwise AND and widen result to `xs:long` or `xs:unsignedLong`.
                let res = v1 & v2;
                Ok(if signed1 {
                    // Signed pair: preserve two's-complement 64-bit sign interpretation.
                    DfdlValue::Long(res as i64)
                } else {
                    // Unsigned pair: return full 64-bit unsigned pattern.
                    DfdlValue::UnsignedLong(res)
                })
            }
            "bitOr" => {
                // Validate both operands as fixed-width integers and extract `(raw_u64, is_signed)`.
                let (v1, signed1) = validate_bitwise_operand(get_checked(args, 0)?, "bitOr")?;
                let (v2, signed2) = validate_bitwise_operand(get_checked(args, 1)?, "bitOr")?;
                // Reject mixed signed/unsigned pairs with a Schema Definition Error.
                if signed1 != signed2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Arguments to dfdlx:bitOr must match in signedness",
                    ));
                }
                // Compute 64-bit bitwise OR and preserve the common signedness in the 64-bit result.
                let res = v1 | v2;
                Ok(if signed1 {
                    // Signed pair: preserve two's-complement 64-bit sign interpretation.
                    DfdlValue::Long(res as i64)
                } else {
                    // Unsigned pair: return full 64-bit unsigned pattern.
                    DfdlValue::UnsignedLong(res)
                })
            }
            "bitXor" => {
                // Validate both operands as fixed-width integers and extract `(raw_u64, is_signed)`.
                let (v1, signed1) = validate_bitwise_operand(get_checked(args, 0)?, "bitXor")?;
                let (v2, signed2) = validate_bitwise_operand(get_checked(args, 1)?, "bitXor")?;
                // Reject mixed signed/unsigned pairs with a Schema Definition Error.
                if signed1 != signed2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Arguments to dfdlx:bitXor must match in signedness",
                    ));
                }
                // Compute 64-bit bitwise XOR and preserve the common signedness in the 64-bit result.
                let res = v1 ^ v2;
                Ok(if signed1 {
                    // Signed pair: preserve two's-complement 64-bit sign interpretation.
                    DfdlValue::Long(res as i64)
                } else {
                    // Unsigned pair: return full 64-bit unsigned pattern.
                    DfdlValue::UnsignedLong(res)
                })
            }
            "bitNot" => {
                // Keep the operand's width so unsigned subtypes stay within range.
                let arg = get_checked(args, 0)?;
                validate_bitwise_operand(arg, "bitNot")?;
                // Apply one's-complement bitwise NOT at the exact source integer bit width.
                Ok(match arg {
                    // Signed subtypes: invert all bits including sign bit within subtype width.
                    DfdlValue::Byte(n) => DfdlValue::Byte(!*n),
                    DfdlValue::Short(n) => DfdlValue::Short(!*n),
                    DfdlValue::Int(n) => DfdlValue::Int(!*n),
                    DfdlValue::Long(n) => DfdlValue::Long(!*n),
                    // Unsigned subtypes: invert within exact unsigned width so no upper bits leak.
                    DfdlValue::UnsignedByte(n) => DfdlValue::UnsignedByte(!*n),
                    DfdlValue::UnsignedShort(n) => DfdlValue::UnsignedShort(!*n),
                    DfdlValue::UnsignedInt(n) => DfdlValue::UnsignedInt(!*n),
                    DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(!*n),
                    // Unreachable after `validate_bitwise_operand`, kept for exhaustiveness.
                    other => other.clone(),
                })
            }
            "leftShift" => {
                // First argument determines both value and bit width; second argument is shift count.
                let arg = get_checked(args, 0)?;
                validate_bitwise_operand(arg, "leftShift")?;
                let count = value_to_i64(get_checked(args, 1)?);
                // Match concrete integer type width (`8`, `16`, `32`, or `64` bits) for shift bounds.
                let bit_width: i64 = match arg {
                    // 8-bit integer subtypes (`xs:byte`, `xs:unsignedByte`).
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => 8,
                    // 16-bit integer subtypes (`xs:short`, `xs:unsignedShort`).
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 16,
                    // 32-bit integer subtypes (`xs:int`, `xs:unsignedInt`).
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => 32,
                    // 64-bit integer types (`xs:long`, `xs:unsignedLong`).
                    _ => 64,
                };
                // Shift count must lie in `[0, bit_width - 1]`; negative or >= width is an SDE.
                if count < 0 || count >= bit_width {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Shift count must be between 0 and {} (less than {}), but was {}",
                            bit_width.saturating_sub(1),
                            bit_width,
                            count
                        ),
                    ));
                }
                let c = count as u32;
                // Perform logical left shift in the unsigned domain of matching width, then restore
                // signedness so high bits shift out cleanly without UB and subtype width is preserved.
                Ok(match arg {
                    // Signed subtypes: shift via unsigned bit-pattern cast, then reinterpret two's-complement.
                    DfdlValue::Byte(n) => DfdlValue::Byte(((*n as u8).wrapping_shl(c)) as i8),
                    DfdlValue::Short(n) => DfdlValue::Short(((*n as u16).wrapping_shl(c)) as i16),
                    DfdlValue::Int(n) => DfdlValue::Int(((*n as u32).wrapping_shl(c)) as i32),
                    DfdlValue::Long(n) => DfdlValue::Long(((*n as u64).wrapping_shl(c)) as i64),
                    // Unsigned subtypes: direct wrapping left shift within the subtype's bit width.
                    DfdlValue::UnsignedByte(n) => DfdlValue::UnsignedByte(n.wrapping_shl(c)),
                    DfdlValue::UnsignedShort(n) => DfdlValue::UnsignedShort(n.wrapping_shl(c)),
                    DfdlValue::UnsignedInt(n) => DfdlValue::UnsignedInt(n.wrapping_shl(c)),
                    DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(n.wrapping_shl(c)),
                    // Unreachable after `validate_bitwise_operand`, kept for exhaustiveness.
                    other => other.clone(),
                })
            }
            "rightShift" => {
                // First argument determines value, signedness (arithmetic vs logical), and bit width.
                let arg = get_checked(args, 0)?;
                validate_bitwise_operand(arg, "rightShift")?;
                let count = value_to_i64(get_checked(args, 1)?);
                // Match concrete integer type width (`8`, `16`, `32`, or `64` bits) for shift bounds.
                let bit_width: i64 = match arg {
                    // 8-bit integer subtypes (`xs:byte`, `xs:unsignedByte`).
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => 8,
                    // 16-bit integer subtypes (`xs:short`, `xs:unsignedShort`).
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 16,
                    // 32-bit integer subtypes (`xs:int`, `xs:unsignedInt`).
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => 32,
                    // 64-bit integer types (`xs:long`, `xs:unsignedLong`).
                    _ => 64,
                };
                // Enforce strict `[0, bit_width - 1]` range to match Daffodil's shift semantics.
                if count < 0 || count >= bit_width {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Shift count must be between 0 and {} (less than {}), but was {}",
                            bit_width.saturating_sub(1),
                            bit_width,
                            count
                        ),
                    ));
                }
                let c = count as u32;
                // Rust `wrapping_shr` performs arithmetic sign-extending right shift on signed
                // primitives (`i8`..`i64`) and logical zero-filling right shift on unsigned (`u8`..`u64`).
                Ok(match arg {
                    // Signed subtypes: arithmetic right shift propagates the sign bit.
                    DfdlValue::Byte(n) => DfdlValue::Byte(n.wrapping_shr(c)),
                    DfdlValue::Short(n) => DfdlValue::Short(n.wrapping_shr(c)),
                    DfdlValue::Int(n) => DfdlValue::Int(n.wrapping_shr(c)),
                    DfdlValue::Long(n) => DfdlValue::Long(n.wrapping_shr(c)),
                    // Unsigned subtypes: logical right shift fills vacated MSBs with zeros.
                    DfdlValue::UnsignedByte(n) => DfdlValue::UnsignedByte(n.wrapping_shr(c)),
                    DfdlValue::UnsignedShort(n) => DfdlValue::UnsignedShort(n.wrapping_shr(c)),
                    DfdlValue::UnsignedInt(n) => DfdlValue::UnsignedInt(n.wrapping_shr(c)),
                    DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(n.wrapping_shr(c)),
                    // Unreachable after `validate_bitwise_operand`, kept for exhaustiveness.
                    other => other.clone(),
                })
            }
            "lookAhead" => {
                // DFDL §18.5 / Daffodil dfdlx:lookAhead(bitOffset, bitSize):
                // both arguments must be non-negative integers without silent coercion to 0.
                let parse_uint_arg = |idx: usize| -> DFDLResult<usize> {
                    let val = get_checked(args, idx).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdlx:lookAhead requires two integer arguments (bitOffset, bitSize)",
                        )
                    })?;
                    // Require an exact integer value (`as_i128`) so non-numeric strings or floats fail cleanly.
                    let n = val.as_i128().ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdlx:lookAhead requires two integer arguments (bitOffset, bitSize)",
                        )
                    })?;
                    // Reject negative offsets or bit widths as out-of-range for `xs:unsignedInt`.
                    if n < 0 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: out of range for xs:unsignedInt: {}",
                                n
                            ),
                        ));
                    }
                    // Convert to `usize` for bitstream indexing, flagging `> usize::MAX` as out of range.
                    usize::try_from(n).map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: out of range for xs:unsignedInt: {}",
                                n
                            ),
                        )
                    })
                };
                // Parse 0-based `bitOffset` and requested `bitSize` (both in bits).
                let offset = parse_uint_arg(0)?;
                let bitsize = parse_uint_arg(1)?;
                // `lookahead_fn` returns a `u128`, so reading more than 128 bits is an implementation limit.
                if bitsize > 128 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Look-ahead bitSize exceeds 128 bits limit",
                    ));
                }
                // Guard against unbounded forward buffering: cap `bitOffset + bitSize` at 512 bits
                // using saturating addition to prevent `usize` overflow on large offsets.
                let total_dist = offset.saturating_add(bitsize);
                if total_dist > 512 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Look-ahead distance of {} bits exceeds implementation defined limit of 512 bits",
                            total_dist
                        ),
                    ));
                }
                // Lookahead is only valid when evaluating against an active parse bitstream.
                let la_fn = ctx.lookahead_fn.ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdlx:lookAhead requires an active parse bitstream",
                    )
                })?;
                // Read `bitsize` bits starting `offset` bits ahead without advancing the stream cursor.
                let val = la_fn(offset, bitsize)?;
                // Return `UnsignedLong` when the result fits in 64 bits; promote wider values (65..=128 bits)
                // to `xs:decimal` lexical representation so no high bits are truncated.
                if val <= (u64::MAX as u128) {
                    // Fits natively in `xs:unsignedLong` (`0..=u64::MAX`).
                    Ok(DfdlValue::UnsignedLong(val as u64))
                } else {
                    // Exceeds 64 bits: format full `u128` value as `xs:decimal`.
                    Ok(DfdlValue::Decimal(format!("{}", val)))
                }
            }
            "currentPosition" => {
                // Convert 0-based internal `current_bit_pos` to 1-based DFDL position when both stream
                // position and unit argument are present; otherwise fall back to 0.
                if let (Some(bit_pos), Some(unit_arg)) = (ctx.current_bit_pos, args.first()) {
                    let unit = format!("{}", unit_arg);
                    match unit.as_str() {
                        // 1-based bit offset (`bit_pos + 1`), saturating on extreme stream lengths.
                        "bits" => Ok(DfdlValue::Long(bit_pos.saturating_add(1) as i64)),
                        // 1-based byte offset (`(bit_pos / 8) + 1`) identifying the byte containing `bit_pos`.
                        "bytes" => Ok(DfdlValue::Long((bit_pos >> 3).saturating_add(1) as i64)),
                        // Reject unrecognized unit strings as a Schema Definition Error.
                        _ => Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: Invalid unit '{}' for dfdlx:currentPosition (expected 'bits' or 'bytes')",
                                unit
                            ),
                        )),
                    }
                } else {
                    // No active bitstream position or 0-arg call: return 0 per fallback convention.
                    Ok(DfdlValue::Long(0))
                }
            }
            "doubleFromRawLong" => {
                // Reinterpret a 64-bit integer's two's-complement bits directly as an IEEE-754 `f64`.
                let arg = get_checked(args, 0)?;
                let raw = arg.as_i128().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdlx:doubleFromRawLong requires an integer argument",
                    )
                })?;
                // Cast `i128 -> i64 -> u64` to preserve low 64 bits verbatim, then decode IEEE-754 binary64.
                Ok(DfdlValue::Double(f64::from_bits((raw as i64) as u64)))
            }
            "doubleToRawLong" => {
                // Reinterpret any numeric value (converted to `f64`) into its raw IEEE-754 `i64` bit pattern.
                let arg = get_checked(args, 0)?;
                if !arg.simple_type().is_numeric() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdlx:doubleToRawLong requires a numeric argument",
                    ));
                }
                Ok(DfdlValue::Long(value_to_f64(arg).to_bits() as i64))
            }
            // Delegate banker's rounding (with optional precision) to the shared `fn:round-half-to-even` logic.
            "roundHalfToEven" => eval_round_half_to_even(args),
            // Pass-through diagnostic identity function (`dfdlx:trace($value, $label?)`).
            "trace" => Ok(get_checked(args, 0)?.clone()),
            // Unknown function local name: signal `None` so caller emits Unsupported function error.
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
