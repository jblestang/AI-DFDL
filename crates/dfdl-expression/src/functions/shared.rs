//! Shared implementation helpers reused across multiple built-in function namespaces.
//!
//! # Purpose and Architecture
//!
//! DFDL expressions evaluate functions across four built-in namespaces: XPath 2.0 (`fn:`),
//! XML Schema 1.0 constructors (`xs:`), DFDL 1.0 constructors and utilities (`dfdl:`), and
//! Apache Daffodil extensions (`dfdlx:`). Several operations share identical or nearly identical
//! evaluation semantics across those namespaces, differing only in namespace-specific diagnostics
//! or small lexical extensions. Centralizing them here prevents behavioral drift between
//! `functions::xpath`, `functions::xsd`, `functions::dfdl`, and `functions::dfdlx`.
//!
//! # Exported Primitives
//!
//! - `resolve_zero_arg_context_str`: Resolves the implicit context item string value for
//!   zero-argument `fn:string()` and `fn:string-length()`.
//! - `cast_to_int!`: Shared macro generating `xs:*` and `dfdl:*` integer constructor casts
//!   (`byte`, `short`, `int`, `long`, `unsignedByte`, `unsignedShort`, `unsignedInt`,
//!   `unsignedLong`), including optional `'x'`-prefixed hex literal parsing for `dfdl:*`.
//! - `eval_hex_binary_cast`: Shared evaluator for `xs:hexBinary` and `dfdl:hexBinary` casts.
//! - `eval_round_half_to_even`: Shared evaluator for `fn:round-half-to-even` and
//!   `dfdlx:roundHalfToEven`.
//!
//! # Key Invariants
//!
//! - `#![no_std]` compatibility: uses `alloc` containers and pure-Rust decimal/float helpers
//!   (`xpath_floor_f64`, `xpath_ceil_f64`, `parse_decimal_lexical`) with no `std` dependency.
//! - Diagnostic parity: distinguishes compile-time `SchemaDefinition` errors (disallowed source
//!   types) from runtime processing errors (`ValueOutOfRange`, `ConversionFailed`,
//!   `MaxHexDigitsExceeded`) keyed by caller-supplied `proc_kind` and `proc_pfx`.
//!
//! # Namespace Comparison
//!
//! ```text
//! Operation               | xs:* (XML Schema)         | dfdl:* (DFDL 1.0)
//! ------------------------+---------------------------+------------------------------------
//! cast_to_int! ('x' hex)  | Rejected (ConversionFail) | Accepted up to 2*sizeof(T) nibbles
//! cast_to_int! (HexBin)   | SchemaDefinition (err)    | SchemaDefinition (dfdl-specific msg)
//! eval_hex_binary_cast    | HexBinary | String only   | Also encodes integers & decimals BE
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath Functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Double/Decimal Rounding & Math)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (DFDL Constructor Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::context::ExprContext;
use crate::helpers::*;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Resolves the 0-argument context element's string value for `fn:string()` / `fn:string-length()`.
///
/// When `fn:string()` or `fn:string-length()` is invoked with zero arguments, XPath 2.0
/// specifies that the function operates on the current context item (`.`). This helper looks
/// up the active infoset element at `(ctx.current_path, ctx.occurs_index)` and converts its
/// scalar value to its canonical lexical string representation.
///
/// # Arguments
///
/// - `ctx`: Active expression evaluation context providing `current_path`, `occurs_index`,
///   and infoset lookup.
///
/// # Returns
///
/// Returns `Ok(String)` containing the formatted scalar value if the context element holds
/// `ElementState::Value`, or `Ok(String::new())` if the resolved element is complex, nilled,
/// or otherwise has no scalar value.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if no context element exists at
/// `(ctx.current_path, ctx.occurs_index)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(super) fn resolve_zero_arg_context_str(ctx: &ExprContext<'_>) -> DFDLResult<String> {
    // Look up the element corresponding to the current expression context and occurrence.
    if let Some(el) = ctx.find_element_with_context(ctx.current_path, ctx.occurs_index) {
        // Format scalar values via `Display`; complex/empty/nilled states yield an empty string.
        return Ok(match &el.state {
            dfdl_infoset::state::ElementState::Value(v) => format!("{}", v),
            _ => String::new(),
        });
    }
    // Fail when a zero-argument string function is evaluated without an active context node.
    Err(DFDLError::expr_static(
        dfdl_types::ExprKind::NodeHasNoValue,
        "Expression Evaluation Error: 0-argument string function has no context item",
    ))
}

/// Generates conversion logic from any `DfdlValue` to a fixed-width signed or unsigned integer.
///
/// Used by both `xs:*` constructor functions (`$is_dfdl_ns = false`) and `dfdl:*` constructor
/// functions (`$is_dfdl_ns = true`) for `byte`, `short`, `int`, `long`, `unsignedByte`,
/// `unsignedShort`, `unsignedInt`, and `unsignedLong`.
///
/// # Macro Parameters
///
/// - `$arg`: Reference to the input `&DfdlValue` being cast.
/// - `$type_name`: XML Schema / DFDL type name string (e.g., `"int"`, `"unsignedLong"`).
/// - `$target_type`: Concrete Rust integer type (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`).
/// - `$variant`: Target `DfdlValue` enum variant identifier (`Int`, `UnsignedLong`, etc.).
/// - `$proc_kind`: `DFDLErrorKind` used for runtime processing/evaluation errors.
/// - `$proc_pfx`: Prefix string used in runtime error messages (e.g., `"Expression Evaluation Error"`).
/// - `$is_dfdl_ns`: `bool` selecting DFDL-specific semantics (`'x'`-prefixed hex literals and
///   explicit rejection of `xs:hexBinary` inputs) versus standard XML Schema casting.
///
/// # Conversion Rules
///
/// - Integer inputs use checked `try_into()` conversion; overflow produces `ValueOutOfRange`.
/// - `Float` and `Double` inputs reject `NaN`/`INF`/`-INF`, truncate toward zero via
///   `xpath_floor_f64` / `xpath_ceil_f64`, and verify bounds against `$target_type`.
/// - `Boolean` maps `true` to `1` and `false` to `0`.
/// - `String` trims surrounding whitespace; when `$is_dfdl_ns` is `true`, a leading `'x'`
///   triggers hexadecimal parsing capped at `2 * size_of::<$target_type>()` digits.
/// - `Decimal` truncates fractional digits for standard lexical decimals or falls back to
///   `f64` truncation when scientific notation (`e`/`E`) is present.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` (`ConversionFailed`) for disallowed source types (and
///   `DfdlValue::HexBinary` under `$is_dfdl_ns = true`).
/// - `$proc_kind` with `ValueOutOfRange`, `ConversionFailed`, or `MaxHexDigitsExceeded` for
///   runtime lexical or range failures.
///
/// # Edge Cases
///
/// - `dfdl:byte("xFF")`: parses `0xFF` = `255`, which fits `max_hex = 2` nibbles, then fails
///   `ValueOutOfRange` because `255 > i8::MAX` (`127`). `dfdl:unsignedByte("xFF")` succeeds (`255`).
/// - `xs:int(-3.9)` and `dfdl:int(-3.9)`: truncate toward zero to `-3`, not floor `-4`.
/// - `xs:long(9223372036854775808.0)`: rejected via `trunc >= max_limit` (`i64::MAX as f64`
///   rounds up to `2^63` in IEEE-754 double precision).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
macro_rules! cast_to_int {
    ($arg:expr, $type_name:expr, $target_type:ty, $variant:ident, $proc_kind:expr, $proc_pfx:expr, $is_dfdl_ns:expr) => {{
        // Formats a runtime range-violation error with `ValueOutOfRange`.
        let err = |v: &DfdlValue| {
            DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange).project_to_kind($proc_kind),
                &alloc::format!(
                    "{}: Cannot convert '{}' to xs:{} (value {} out of range for {})",
                    $proc_pfx, v, $type_name, v, $type_name
                ),
            )
            .with_code(dfdl_types::error::DFDLErrorCode::ValueOutOfRange)
        };
        // Formats a schema-definition error for statically incompatible source types.
        let err_type = |v: &DfdlValue| {
            DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyRange,
                &alloc::format!(
                    "Schema Definition Error: Cannot convert '{}' to xs:{}",
                    v, $type_name
                ),
            )
            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
        };
        // Formats a runtime lexical/conversion error when parsing a string or decimal fails.
        let err_str = |s: &str| {
            DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange).project_to_kind($proc_kind),
                &alloc::format!(
                    "{}: expression evaluation error: Cannot convert '{}' from String to Long (not a valid xs:long, out of range, cannot convert to xs:{})",
                    $proc_pfx, s, $type_name
                ),
            )
            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
        };
        // Dispatch conversion according to the runtime `DfdlValue` variant.
        let res: $target_type = match $arg {
            // `xs:int` / `xs:long`: signed range check; rejects negative inputs on unsigned targets.
            DfdlValue::Int(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::Long(n) => (*n).try_into().map_err(|_| err($arg))?,
            // `xs:short` / `xs:byte`: signed 16- and 8-bit inputs.
            DfdlValue::Short(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::Byte(n) => (*n).try_into().map_err(|_| err($arg))?,
            // Unsigned integer sources: checked conversion rejects values above `$target_type::MAX`
            // (for example `UnsignedLong > i64::MAX` when casting to `xs:long`).
            DfdlValue::UnsignedLong(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::UnsignedInt(n) => (*n).try_into().map_err(|_| err($arg))?,
            // `xs:unsignedShort` / `xs:unsignedByte`: unsigned 16- and 8-bit inputs.
            DfdlValue::UnsignedShort(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::UnsignedByte(n) => (*n).try_into().map_err(|_| err($arg))?,
            // `xs:float` must be finite, truncated toward zero, and within target bounds.
            DfdlValue::Float(f) => {
                // Reject `NaN`, `+INF`, and `-INF` as out-of-range float inputs.
                if !f.is_finite() {
                    return Err(DFDLError::from_class(dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ValueOutOfRange).project_to_kind($proc_kind),
                        &alloc::format!(
                            "{}: Cannot convert '{}' from float to xs:{} (out of range)",
                            $proc_pfx, f, $type_name
                        ),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ValueOutOfRange));
                }
                // Widen losslessly to `f64` and truncate toward zero (floor for >= 0, ceil for < 0).
                let f64_val = *f as f64;
                let trunc = if f64_val >= 0.0 {
                    xpath_floor_f64(f64_val)
                } else {
                    xpath_ceil_f64(f64_val)
                };
                // For 64-bit targets (`i64`/`u64`), `MAX as f64` rounds up to `2^63`/`2^64`, so
                // `trunc == max_limit` is already out of range and requires strict `< max_limit`.
                let max_limit = <$target_type>::MAX as f64;
                let out_of_upper = if core::mem::size_of::<$target_type>() == 8 {
                    trunc >= max_limit
                } else {
                    trunc > max_limit
                };
                // Verify both lower and upper bounds before performing the `as` cast.
                if trunc < (<$target_type>::MIN as f64) || out_of_upper {
                    return Err(err($arg));
                }
                trunc as $target_type
            }
            // `xs:double` follows the same finiteness, zero-truncation, and range checks as `Float`.
            DfdlValue::Double(f) => {
                // Reject `NaN`, `+INF`, and `-INF`.
                if !f.is_finite() {
                    return Err(DFDLError::from_class(dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ValueOutOfRange).project_to_kind($proc_kind),
                        &alloc::format!(
                            "{}: Cannot convert '{}' from double to xs:{} (out of range)",
                            $proc_pfx, f, $type_name
                        ),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ValueOutOfRange));
                }
                // Truncate toward zero using `#![no_std]` floor/ceil helpers.
                let trunc = if *f >= 0.0 {
                    xpath_floor_f64(*f)
                } else {
                    xpath_ceil_f64(*f)
                };
                // Guard the 64-bit upper boundary where `MAX as f64` rounds up to `2^63` or `2^64`.
                let max_limit = <$target_type>::MAX as f64;
                let out_of_upper = if core::mem::size_of::<$target_type>() == 8 {
                    trunc >= max_limit
                } else {
                    trunc > max_limit
                };
                // Reject out-of-range doubles prior to saturating/truncating `as` conversion.
                if trunc < (<$target_type>::MIN as f64) || out_of_upper {
                    return Err(err($arg));
                }
                trunc as $target_type
            }
            // XPath/DFDL boolean-to-integer conversion maps `true` -> `1` and `false` -> `0`.
            DfdlValue::Boolean(b) => {
                let v: i32 = if *b { 1 } else { 0 };
                v.try_into().map_err(|_| err($arg))?
            }
            // `xs:string` trims whitespace and optionally supports DFDL `'x'`-prefixed hex literals.
            DfdlValue::String(s) => {
                let trimmed = s.trim();
                if $is_dfdl_ns {
                    // DFDL §18.5.4 constructors accept `'x'<hexdigits>` up to target byte width * 2.
                    if let Some(hex) = trimmed.strip_prefix('x') {
                        // Compute maximum allowed hex nibbles (`2` per byte of `$target_type`).
                        let max_hex = core::mem::size_of::<$target_type>().saturating_mul(2);
                        // Daffodil reports target family `"unsignedLong"` or `"long"` in error text.
                        let err_type_str = if $type_name == "unsignedLong" {
                            "unsignedLong"
                        } else {
                            "long"
                        };
                        // Reject empty `'x'` or strings containing non-hexadecimal ASCII characters.
                        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(DFDLError::from_class(dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ConversionFailed).project_to_kind($proc_kind),
                                &alloc::format!(
                                    "{}: Cannot convert to type {}: For input string: \"{}\"",
                                    $proc_pfx, err_type_str, hex
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                        }
                        // Enforce the target type's nibble limit (`2` per byte, e.g. 8 for `int`).
                        if hex.len() > max_hex {
                            return Err(DFDLError::from_class(dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::MaxHexDigitsExceeded).project_to_kind($proc_kind),
                                &alloc::format!(
                                    "{}: dfdl:{}: '{}' violates maximum hex digits ({})",
                                    $proc_pfx, $type_name, trimmed, max_hex
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::MaxHexDigitsExceeded));
                        }
                        // Decode unsigned hex magnitude first (handles `<= 16` nibbles in `u64`).
                        let uval = u64::from_str_radix(hex, 16).map_err(|_| {
                            DFDLError::from_class(dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ConversionFailed).project_to_kind($proc_kind),
                                &alloc::format!(
                                    "{}: Cannot convert to type {}: For input string: \"{}\"",
                                    $proc_pfx, err_type_str, hex
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
                        })?;
                        // Convert decoded `u64` into `$target_type`; signed MSB values overflow here.
                        uval.try_into().map_err(|_| {
                            DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange).project_to_kind($proc_kind),
                                &alloc::format!(
                                    "{}: Value {} is out of range for {} (Cannot convert to type {}: For input string: \"{}\")",
                                    $proc_pfx, uval, $type_name, err_type_str, hex
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ValueOutOfRange)
                        })?
                    } else {
                        // Standard base-10 integer string under `dfdl:*` when no `'x'` prefix is present.
                        trimmed.parse::<$target_type>().map_err(|_| err_str(s))?
                    }
                } else {
                    // `xs:*` constructors do not accept `'x'`-prefixed hex strings; parse base-10 only.
                    trimmed.parse::<$target_type>().map_err(|_| err_str(s))?
                }
            }
            // `xs:decimal` truncates toward zero using exact lexical integer digits when unexponentiated.
            DfdlValue::Decimal(s) => {
                let trimmed = s.trim();
                // Closure producing `ValueOutOfRange` when a valid decimal exceeds `$target_type`.
                let out_of_range = || {
                    DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange).project_to_kind($proc_kind),
                        &alloc::format!(
                            "{}: Value '{}' is out of range for type {}",
                            $proc_pfx,
                            trimmed,
                            $type_name
                        ),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ValueOutOfRange)
                };
                if !trimmed.contains(['e', 'E']) {
                    // Standard decimal lexical form: discard fractional part and normalize leading zeros.
                    if let Some((neg, int_part, _frac_part)) = parse_decimal_lexical(trimmed) {
                        let digits = int_part.trim_start_matches('0');
                        // Preserve `"0"` for zero/negative-zero decimals like `"-0.5"`.
                        let norm = if digits.is_empty() {
                            String::from("0")
                        } else if neg {
                            alloc::format!("-{}", digits)
                        } else {
                            String::from(digits)
                        };
                        // Parse normalized integer digits; failure implies integer range overflow.
                        if let Ok(v) = norm.parse::<$target_type>() {
                            v
                        } else {
                            return Err(out_of_range());
                        }
                    } else {
                        // Malformed decimal string fails with `ConversionFailed`.
                        return Err(err_str(s));
                    }
                } else if let Ok(f) = trimmed.parse::<f64>() {
                    // Scientific-notation fallback: parse as `f64`, truncate toward zero, and check bounds.
                    let trunc = if f >= 0.0 {
                        xpath_floor_f64(f)
                    } else {
                        xpath_ceil_f64(f)
                    };
                    // Apply strict `< max_limit` for 64-bit targets to avoid `f64` rounding overflow.
                    let max_limit = <$target_type>::MAX as f64;
                    let within_upper = if core::mem::size_of::<$target_type>() == 8 {
                        trunc < max_limit
                    } else {
                        trunc <= max_limit
                    };
                    // Also require `f.is_finite()` because huge exponents (e.g. `1e400`) parse as `inf`.
                    if f.is_finite()
                        && trunc >= (<$target_type>::MIN as f64)
                        && within_upper
                    {
                        trunc as $target_type
                    } else {
                        return Err(out_of_range());
                    }
                } else {
                    // Unparseable scientific-notation string fails with `ConversionFailed`.
                    return Err(err_str(s));
                }
            }
            // DFDL integer constructors explicitly reject `xs:hexBinary` with a Schema Definition Error.
            DfdlValue::HexBinary(bytes) if $is_dfdl_ns => {
                // Render raw bytes as uppercase hex pairs for the diagnostic message.
                let hex_str: alloc::string::String = bytes
                    .iter()
                    .map(|b| alloc::format!("{:02X}", b))
                    .collect();
                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:{} received an unrecognized type! 0x{} cannot be cast to dfdl:{}",
                        $type_name, hex_str, $type_name
                    ),
                ));
            }
            // Any other source type (`Date`, `Time`, `DateTime`, or `HexBinary` under `xs:*`) fails.
            _ => return Err(err_type($arg)),
        };
        Ok(DfdlValue::$variant(res))
    }};
}

/// Re-exports `cast_to_int!` to sibling namespace evaluators (`dfdl`, `xsd`).
pub(super) use cast_to_int;

/// Evaluates `xs:hexBinary` (`is_xsd = true`) and `dfdl:hexBinary` (`is_xsd = false`) casts.
///
/// Both constructors decode even-length ASCII hexadecimal strings (`[0-9a-fA-F]`) into raw
/// bytes and pass through existing `DfdlValue::HexBinary` values unchanged. Under `dfdl:hexBinary`
/// (`is_xsd = false`), integer and integer-valued `xs:decimal` arguments are additionally
/// converted to big-endian two's-complement byte sequences according to DFDL §18.5.4.
///
/// # Arguments
///
/// - `arg`: Source `DfdlValue` to cast to `xs:hexBinary`.
/// - `is_xsd`: When `true`, enforces XML Schema rules (only `HexBinary` and `String` are
///   accepted); when `false`, enables DFDL numeric-to-bytes conversion.
/// - `proc_kind`: `DFDLErrorKind` used for runtime lexical/conversion failures.
/// - `proc_pfx`: Prefix string included in runtime diagnostic messages.
///
/// # Returns
///
/// Returns `Ok(DfdlValue::HexBinary(bytes))` containing the big-endian byte vector.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` when `is_xsd` is `true` and `arg` is neither
///   `HexBinary` nor `String`.
/// - `proc_kind` (`ConversionFailed` for decimals, or untyped diagnostic for malformed hex
///   strings) when a string has odd length, contains non-hex characters, or a decimal has
///   a non-zero fractional part.
///
/// # Examples (Two's-Complement Minimal Widths under `dfdl:hexBinary`)
///
/// ```text
/// dfdl:hexBinary(xs:int(-1))    -> [0xFF]         (1-byte signed bucket)
/// dfdl:hexBinary(xs:int(128))   -> [0x00, 0x80]   (2-byte signed bucket; 128 > 127)
/// dfdl:hexBinary(xs:short(255)) -> [0x00, 0xFF]   (fixed 2-byte width of xs:short)
/// xs:hexBinary("0A1b")          -> [0x0A, 0x1B]
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn eval_hex_binary_cast(
    arg: &DfdlValue,
    is_xsd: bool,
    proc_kind: DFDLErrorKind,
    proc_pfx: &'static str,
) -> DFDLResult<DfdlValue> {
    // XML Schema `xs:hexBinary` permits only `xs:hexBinary` and `xs:string` inputs.
    if is_xsd && !matches!(arg, DfdlValue::HexBinary(_) | DfdlValue::String(_)) {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::ExpressionSyntax,
            &format!(
                "Schema Definition Error: xs:hexBinary cannot convert {} to xs:hexBinary",
                arg.simple_type().display_name()
            ),
        ));
    }
    match arg {
        // Identity cast for values already typed as `xs:hexBinary`.
        DfdlValue::HexBinary(b) => Ok(DfdlValue::HexBinary(b.clone())),
        // 8-bit signed byte encodes directly as its single two's-complement octet.
        DfdlValue::Byte(b) => Ok(DfdlValue::HexBinary(alloc::vec![*b as u8])),
        // 8-bit unsigned byte encodes directly as a single octet.
        DfdlValue::UnsignedByte(b) => Ok(DfdlValue::HexBinary(alloc::vec![*b])),
        // 16-bit signed and unsigned integers encode as 2 big-endian bytes.
        DfdlValue::Short(s) => Ok(DfdlValue::HexBinary(s.to_be_bytes().to_vec())),
        DfdlValue::UnsignedShort(s) => Ok(DfdlValue::HexBinary(s.to_be_bytes().to_vec())),
        // 32-bit and 64-bit unsigned integers encode at their full fixed big-endian width (4 / 8 bytes).
        DfdlValue::UnsignedInt(n) => Ok(DfdlValue::HexBinary(n.to_be_bytes().to_vec())),
        DfdlValue::UnsignedLong(n) => Ok(DfdlValue::HexBinary(n.to_be_bytes().to_vec())),
        // Signed 32/64-bit integers shrink to the narrowest 1/2/4/8-byte two's-complement bucket.
        DfdlValue::Int(_) | DfdlValue::Long(_) => {
            // Signed-width minimal buckets preserve test_wave4_constructors_rounding_and_ebv
            // and TDML parity (Functions.tdml::dfdlHexBinary_constructor_03).
            let v = arg.as_i128().unwrap_or(0);
            // Select the narrowest standard signed width (1, 2, 4, or 8 bytes) holding `v`.
            let bytes = if (-128..=127).contains(&v) {
                // Fits in 1-byte signed `i8`.
                alloc::vec![v as i8 as u8]
            } else if (-32768..=32767).contains(&v) {
                // Fits in 2-byte signed `i16` big-endian.
                (v as i16).to_be_bytes().to_vec()
            } else if (-2147483648..=2147483647).contains(&v) {
                // Fits in 4-byte signed `i32` big-endian.
                (v as i32).to_be_bytes().to_vec()
            } else {
                // Otherwise requires full 8-byte signed `i64` big-endian.
                (v as i64).to_be_bytes().to_vec()
            };
            Ok(DfdlValue::HexBinary(bytes))
        }
        // `xs:decimal` must represent an integer; encodes via signed buckets or arbitrary-width BE bytes.
        DfdlValue::Decimal(s) => {
            // Fast path when the decimal string parses directly as an `i128` integer.
            if let Ok(n) = s.trim().parse::<i128>() {
                // Match the same minimal signed buckets (`i8`, `i16`, `i32`, `i64`) before arbitrary-width encoding.
                let bytes = if (-128..=127).contains(&n) {
                    // 1-byte signed bucket `[-128..=127]`.
                    alloc::vec![n as i8 as u8]
                } else if (-32768..=32767).contains(&n) {
                    // 2-byte signed bucket `[-32768..=32767]`.
                    (n as i16).to_be_bytes().to_vec()
                } else if (-2147483648..=2147483647).contains(&n) {
                    // 4-byte signed bucket `[-2147483648..=2147483647]`.
                    (n as i32).to_be_bytes().to_vec()
                } else if (i64::MIN as i128..=i64::MAX as i128).contains(&n) {
                    // 8-byte signed bucket `[i64::MIN..=i64::MAX]`.
                    (n as i64).to_be_bytes().to_vec()
                } else {
                    // Values outside `i64` use arbitrary-precision minimal two's-complement big-endian bytes.
                    decimal_int_to_twos_comp_be_bytes(s).ok_or_else(|| {
                        DFDLError::from_class(
                            dfdl_types::ErrorClass::Expression(
                                dfdl_types::ExprKind::ConversionFailed,
                            )
                            .project_to_kind(proc_kind),
                            &format!("{}: Cannot convert '{}' to hexBinary", proc_pfx, s),
                        )
                        .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
                    })?
                };
                return Ok(DfdlValue::HexBinary(bytes));
            }
            // Fallback for decimals with trailing `.0` or magnitudes exceeding `i128`.
            let bytes = decimal_int_to_twos_comp_be_bytes(s).ok_or_else(|| {
                DFDLError::from_class(
                    dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ConversionFailed)
                        .project_to_kind(proc_kind),
                    &format!("{}: Cannot convert '{}' to hexBinary", proc_pfx, s),
                )
                .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
            })?;
            Ok(DfdlValue::HexBinary(bytes))
        }
        _ => {
            // Decode hex text (typically `DfdlValue::String`) into raw bytes.
            let s = format!("{}", arg);
            let clean = s.trim();
            // XML Schema `xs:hexBinary` requires an even number of hexadecimal nibbles.
            if clean.len() % 2 != 0 {
                return Err(DFDLError::from_class(
                    dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ConversionFailed)
                        .project_to_kind(proc_kind),
                    &format!(
                        "{}: xs:hexBinary string must have an even number of characters: '{}'",
                        proc_pfx, clean
                    ),
                ));
            }
            // Validate every character is an ASCII hexadecimal digit before decoding pairs.
            for ch in clean.chars() {
                if !ch.is_ascii_hexdigit() {
                    return Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ConversionFailed)
                            .project_to_kind(proc_kind),
                        &format!(
                            "{}: Hex character must be [0-9a-fA-F], found '{}'",
                            proc_pfx, ch
                        ),
                    ));
                }
            }
            // Convert each 2-nibble slice into one `u8` byte in big-endian string order.
            let mut bytes = Vec::new();
            for i in (0..clean.len()).step_by(2) {
                // Bounds-checked slice avoids indexing panics even if length invariants change.
                let end = i.saturating_add(2).min(clean.len());
                if let Some(sub) = clean.get(i..end) {
                    let b = u8::from_str_radix(sub, 16).map_err(|_| {
                        DFDLError::from_class(
                            dfdl_types::ErrorClass::Expression(
                                dfdl_types::ExprKind::ConversionFailed,
                            )
                            .project_to_kind(proc_kind),
                            &format!("{}: Invalid hex byte '{}'", proc_pfx, sub),
                        )
                    })?;
                    bytes.push(b);
                }
            }
            Ok(DfdlValue::HexBinary(bytes))
        }
    }
}

/// Rounds an exact `i128` using XPath `fn:round-half-to-even` at `precision`.
///
/// For `precision >= 0`, every integer is already exact at that decimal place and is returned
/// unchanged. For `precision < 0`, rounds to the nearest multiple of `10^(-precision)` with
/// exact half-way ties (`|rem| == 10^(-precision) / 2`) broken toward an even quotient.
///
/// # Arguments
///
/// - `val`: Exact 128-bit signed integer to round.
/// - `precision`: Decimal digit position relative to the units place (`0` = units, `-1` = tens,
///   `-2` = hundreds, etc.).
///
/// # Returns
///
/// Returns the rounded `i128`, or `0` when `precision <= -39` (since `10^39 > i128::MAX` and
/// every `i128` has magnitude strictly less than `0.5 * 10^39`). Uses saturating arithmetic
/// to remain panic-free at extreme `i128` boundaries.
///
/// # Examples
///
/// ```text
/// round_i128_half_to_even(15, -1)  == 20   (tie: q=1 is odd -> rounds away from zero)
/// round_i128_half_to_even(25, -1)  == 20   (tie: q=2 is even -> stays 2)
/// round_i128_half_to_even(-15, -1) == -20  (tie: q=-1 is odd -> rounds away from zero)
/// round_i128_half_to_even(42, 2)   == 42   (precision >= 0 -> no-op)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn round_i128_half_to_even(val: i128, precision: i32) -> i128 {
    // Integers have no fractional digits, so non-negative precision is a no-op.
    if precision >= 0 {
        return val;
    }
    // `10^39` exceeds `i128::MAX` (~1.7e38), so any `i128` rounds to `0` at `precision <= -39`.
    let scale_pow = precision.unsigned_abs();
    if scale_pow >= 39 {
        return 0;
    }
    // Split `val` into quotient `q` and remainder `rem` modulo `10^scale_pow`.
    let factor = 10i128.pow(scale_pow);
    let q = val.checked_div(factor).unwrap_or(0);
    let rem = val.checked_rem(factor).unwrap_or(0);
    // Compare remainder magnitude against exact half (`factor / 2`, always even since `10^k` is even).
    let abs_rem = rem.unsigned_abs();
    let half = (factor / 2) as u128;
    // Round away from zero when strictly past half, or on an exact tie with an odd quotient.
    let rounded_q = if abs_rem > half || (abs_rem == half && q % 2 != 0) {
        // Step away from zero so negative ties (e.g. `-15` at `-1`) round to `-20`.
        if val >= 0 {
            q.saturating_add(1)
        } else {
            q.saturating_sub(1)
        }
    } else {
        // Keep quotient unchanged when below half or on an exact tie with an even quotient.
        q
    };
    // Rescale rounded quotient back to integer units using saturating multiplication.
    rounded_q.saturating_mul(factor)
}

/// Shared implementation for `fn:round-half-to-even` and `dfdlx:roundHalfToEven`.
///
/// Rounds the numeric value in `args[0]` to the decimal place given by optional `args[1]`
/// (defaulting to `0`), breaking exact halfway ties toward the nearest even digit at that
/// precision. Preserves the input numeric type whenever possible, widening integer types only
/// if negative-precision rounding overflows the source bit width.
///
/// # Arguments
///
/// - `args`: Slice of 1 or 2 `DfdlValue` items:
///   - `args[0]`: Required numeric value (`Float`, `Double`, `Decimal`, or signed/unsigned
///     integer).
///   - `args[1]`: Optional integer precision (`i32` semantics; values outside `i32` range are
///     clamped, and `xs:decimal` values must have zero fractional digits). Defaults to `0`.
///
/// # Returns
///
/// Returns `Ok(DfdlValue)` with the rounded value. Signed/unsigned integer inputs stay in their
/// original variant when the rounded result fits; otherwise they widen (`Byte`/`Short` -> `Int`,
/// `UnsignedByte`/`UnsignedShort` -> `UnsignedInt`, `UnsignedInt` -> `UnsignedLong`, and
/// beyond `i64`/`u64` -> `Decimal`).
///
/// # Errors
///
/// - Missing `args[0]` propagates the `get_checked` error.
/// - `DFDLErrorKind::SchemaDefinition` if `args[0]` is non-numeric or `args[1]` is not an
///   integer (or is a `Decimal` with a non-zero fractional component).
///
/// # Examples
///
/// ```text
/// round-half-to-even(xs:decimal("1.25"), 1)   -> xs:decimal("1.2")
/// round-half-to-even(xs:decimal("1.35"), 1)   -> xs:decimal("1.4")
/// round-half-to-even(xs:byte(15), -1)         -> xs:byte(20)
/// round-half-to-even(xs:byte(126), -1)        -> xs:int(130) (widened on i8 overflow)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(super) fn eval_round_half_to_even(args: &[DfdlValue]) -> DFDLResult<DfdlValue> {
    // Validate that the first argument is present and belongs to a numeric XSD type.
    let arg0 = get_checked(args, 0)?;
    if !arg0.simple_type().is_numeric() {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::ExpressionSyntax,
            &format!(
                "Schema Definition Error: First argument must be of numeric type but was {}",
                arg0.simple_type().display_name()
            ),
        ));
    }
    // Extract optional second precision argument, defaulting to `0` (round to whole number).
    let precision: i32 = match args.get(1) {
        // 1-argument call rounds to integer precision (`0`).
        None => 0,
        // Small signed integer types widen losslessly into `i32`.
        Some(DfdlValue::Byte(n)) => i32::from(*n),
        Some(DfdlValue::Short(n)) => i32::from(*n),
        Some(DfdlValue::Int(n)) => *n,
        // Clamp 64-bit signed precision to `i32` bounds; extreme values are saturated cleanly.
        Some(DfdlValue::Long(n)) => (*n).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        // Small unsigned integer types widen losslessly into `i32`.
        Some(DfdlValue::UnsignedByte(n)) => i32::from(*n),
        Some(DfdlValue::UnsignedShort(n)) => i32::from(*n),
        // Clamp `u32` and `u64` precision to `i32::MAX` (positive beyond float/decimal digits).
        Some(DfdlValue::UnsignedInt(n)) => (*n).min(i32::MAX as u32) as i32,
        Some(DfdlValue::UnsignedLong(n)) => (*n).min(i32::MAX as u64) as i32,
        // Accept `xs:decimal` precision only if it is lexically valid with zero fractional digits.
        Some(DfdlValue::Decimal(s)) => {
            let trimmed = s.trim();
            // Reject malformed decimal strings.
            let Some((neg, int_part, frac_part)) = parse_decimal_lexical(trimmed) else {
                return Err(DFDLError::sde(dfdl_types::SdeKind::MalformedSchemaXml,
                    &format!(
                        "Schema Definition Error: Precision argument to fn:round-half-to-even must be an integer, got '{}'",
                        s
                    ),
                ));
            };
            // Reject non-zero fractional digits (e.g., `1.5` is invalid as a precision).
            if frac_part.bytes().any(|b| b != b'0') {
                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                    &format!(
                        "Schema Definition Error: Precision argument to fn:round-half-to-even must be an integer, got '{}'",
                        s
                    ),
                ));
            }
            // Reconstruct signed integer text without fractional suffix for parsing.
            let signed = if neg {
                format!("-{}", int_part)
            } else {
                int_part.to_string()
            };
            // Clamp huge integer-valued decimals to `i32::MIN` / `i32::MAX`.
            signed.parse::<i64>().map_or_else(
                |_| if neg { i32::MIN } else { i32::MAX },
                |v| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            )
        }
        // Any non-integer precision type (float, double, string, boolean, etc.) is rejected.
        Some(other) => {
            return Err(DFDLError::sde(dfdl_types::SdeKind::IncompatiblePropertyForType,
                &format!(
                    "Schema Definition Error: Precision argument to fn:round-half-to-even must be an integer, got {}",
                    other.simple_type().display_name()
                ),
            ));
        }
    };
    // Fallback widener when a rounded integer overflows its narrower signed/unsigned representation.
    let widen_int = |r: i128| -> DfdlValue {
        if let Ok(v) = i64::try_from(r) {
            DfdlValue::Long(v)
        } else {
            DfdlValue::Decimal(format!("{}", r))
        }
    };
    // Dispatch rounding by `arg0` numeric representation while preserving or minimally widening type.
    match arg0 {
        // `xs:float` delegates to shortest-decimal IEEE-754 `f32` half-to-even rounding.
        DfdlValue::Float(f) => Ok(DfdlValue::Float(xpath_round_half_to_even_f32(
            *f, precision,
        ))),
        // `xs:decimal` rounds exact base-10 digits without preserving `-0`.
        DfdlValue::Decimal(s) => Ok(DfdlValue::Decimal(round_decimal_str_half_to_even_ex(
            s, precision, false,
        ))),
        // `xs:double` delegates to shortest-decimal IEEE-754 `f64` half-to-even rounding.
        DfdlValue::Double(f) => Ok(DfdlValue::Double(xpath_round_half_to_even_f64(
            *f, precision,
        ))),
        // `xs:byte`: stays `Byte` if in `[-128..=127]`, else widens to `Int`, `Long`, or `Decimal`.
        DfdlValue::Byte(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(i8::try_from(r).map_or_else(
                |_| i32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::Int),
                DfdlValue::Byte,
            ))
        }
        // `xs:short`: stays `Short` if in `[-32768..=32767]`, else widens to `Int`, `Long`, or `Decimal`.
        DfdlValue::Short(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(i16::try_from(r).map_or_else(
                |_| i32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::Int),
                DfdlValue::Short,
            ))
        }
        // `xs:int`: stays `Int` if in `i32` bounds, else widens via `widen_int`.
        DfdlValue::Int(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(i32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::Int))
        }
        // `xs:long`: stays `Long` if in `i64` bounds, else widens to `Decimal`.
        DfdlValue::Long(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(widen_int(r))
        }
        // `xs:unsignedByte`: stays `UnsignedByte` if `<= 255`, else widens to `UnsignedInt` / `widen_int`.
        DfdlValue::UnsignedByte(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u8::try_from(r).map_or_else(
                |_| u32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedInt),
                DfdlValue::UnsignedByte,
            ))
        }
        // `xs:unsignedShort`: stays `UnsignedShort` if `<= 65535`, else widens to `UnsignedInt` / `widen_int`.
        DfdlValue::UnsignedShort(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u16::try_from(r).map_or_else(
                |_| u32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedInt),
                DfdlValue::UnsignedShort,
            ))
        }
        // `xs:unsignedInt`: stays `UnsignedInt` if `<= u32::MAX`, else widens to `UnsignedLong` / `Decimal`.
        DfdlValue::UnsignedInt(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u32::try_from(r).map_or_else(
                |_| u64::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedLong),
                DfdlValue::UnsignedInt,
            ))
        }
        // `xs:unsignedLong`: stays `UnsignedLong` if `<= u64::MAX`, else widens to `Decimal`.
        DfdlValue::UnsignedLong(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u64::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedLong))
        }
        // Defensive fallback for any other numeric-classified `DfdlValue` variant.
        _ => {
            let num = value_to_f64(arg0);
            Ok(DfdlValue::Double(xpath_round_half_to_even_f64(
                num, precision,
            )))
        }
    }
}
