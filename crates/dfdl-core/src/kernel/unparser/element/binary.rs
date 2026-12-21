//! Binary representation and binary calendar unparsing methods for [`UnparserEngine`].
//!
//! # Architecture Role
//!
//! This module implements scalar binary element unparsing inside the `dfdl-core` unparser kernel.
//! It is invoked when an element's resolved `dfdl:representation` is `binary` and serializes
//! coerced [`DfdlValue`] instances into the underlying bitstream writer (`self.writer`), honoring
//! schema-defined or dynamically evaluated framing, byte order, bit order, length units, and
//! representation-specific encodings.
//!
//! # Supported Binary Representations
//!
//! - **Two's-complement integers**: signed and unsigned integers (`Byte`, `Short`, `Int`, `Long`
//!   and their `Unsigned*` counterparts) across arbitrary bit widths `1..=64`, with range checking
//!   and outputValueCalc (OVC) bit-field parity.
//! - **Nibble-packed numbers**: `packed`, `ibm4690Packed`, and `bcd` representations for integer
//!   and decimal values, supporting custom sign nibbles, virtual decimal points, and odd-nibble
//!   (`8k + 4` bit) framing.
//! - **Binary floating point**: 32-bit `xs:float` and 64-bit `xs:double` in IEEE-754 or IBM 390
//!   hexadecimal float format (`dfdl:binaryFloatRep`, including dynamic DFDL expressions).
//! - **Binary booleans**: 1-to-32-bit booleans with configurable `dfdl:binaryBooleanTrueRep` and
//!   `dfdl:binaryBooleanFalseRep` bit patterns.
//! - **Opaque binary and binary-string values**: `xs:hexBinary` (including sub-byte bit-granular
//!   lengths and fill-byte padding) and string-encoded binary fallback values.
//! - **Arbitrary-precision binary decimals**: `xs:decimal` / `xs:integer` scaled by
//!   `dfdl:binaryDecimalVirtualPoint` via exact decimal-to-two's-complement base-256 conversion
//!   for widths exceeding 64 bits or unbounded prefixed fields.
//! - **Binary calendars**: `xs:dateTime`, `xs:date`, and `xs:time` formatted as `bcd`, `packed`,
//!   `ibm4690Packed`, `binarySeconds` (32-bit signed epoch delta), or `binaryMilliseconds`
//!   (64-bit signed epoch delta).
//!
//! # Key Invariants
//!
//! - **No-std / bounded allocation**: Uses `alloc` with stack buffers (`CalendarDigits::Inline`,
//!   `IsoStackBuf`, fixed byte arrays) on common paths to avoid heap allocations.
//! - **Byte-order vs bit-order interaction**: Multi-byte integer/float byte swapping is only
//!   applied when `dfdl:byteOrder="littleEndian"` and `dfdl:bitOrder="mostSignificantBitFirst"`;
//!   least-significant-bit-first writers handle little-endian ordering natively.
//! - **Error kind distinction**: Invalid static schema lengths yield
//!   `DFDLErrorKind::SchemaDefinition`, whereas runtime expression lengths or `lengthKind="prefixed"`
//!   failures yield `DFDLErrorKind::Unparse`.
//!
//! # Framing and Length-Kind Semantics
//!
//! - `lengthKind="explicit"` and `"prefixed"`: Converts resolved length in `LengthUnits::Bits`
//!   or `LengthUnits::Bytes` to bits (rejecting `LengthUnits::Characters` for all non-string
//!   binary representations per [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)).
//! - `lengthKind="implicit"`: Permitted for fixed-width primitives (`Byte`/`Short`/`Int`/`Long`
//!   and unsigned counterparts at 8/16/32/64 bits, `Float` at 32 bits, `Double` at 64 bits,
//!   `Boolean` at 32 bits, `BinarySeconds` at 32 bits, `BinaryMilliseconds` at 64 bits, and
//!   `xs:hexBinary` with `xs:length`/`xs:maxLength`), and rejected for `xs:decimal`/`xs:integer`
//!   and nibble-packed numbers or calendars without an explicit length.
//! - `lengthKind="delimited"` / `"endOfParent"`: Disallowed for binary integers/decimals with
//!   `binaryNumberRep="binary"`, binary floats, binary booleans, and epoch-based calendars;
//!   permitted for nibble-packed numbers, nibble-packed calendars, and `xs:hexBinary`.
//! - `lengthKind="pattern"`: Restricted strictly to `xs:string` and `xs:hexBinary`.
//!
//! # Nibble-Packed vs Two's-Complement Dispatch
//!
//! `UnparserEngine::unparse_binary_value_with_plan` prioritizes precomputed
//! `PhysicalCodecPlan::BinaryPacked` / `BinaryBcd` plans (or inspects `binaryNumberRep` when
//! no plan is provided) so `packed`, `ibm4690Packed`, and `bcd` values scale via exact base-10
//! arithmetic (`scale_decimal_string_exact`) before two's-complement bit serialization runs.
//!
//! # Type-to-Helper Routing
//!
//! - `Byte`/`Short`/`Int`/`Long` and `Unsigned*` -> `write_ordered_binary_int` (or `write_bits`)
//! - `Boolean` -> `unparse_binary_boolean`
//! - `Float` / `Double` -> `unparse_binary_float32` / `unparse_binary_float64`
//! - `HexBinary` -> `unparse_binary_hex_binary`
//! - `String` -> `unparse_binary_string`
//! - `Decimal` -> `unparse_binary_decimal` (with arbitrary-precision `decimal_digits_to_twos_complement_bytes`)
//! - `DateTime` / `Date` / `Time` -> `unparse_binary_calendar_val`
//!
//! # DFDL Tunables & Compatibility
//!
//! - `schema.disallow_signed_integer_length_1bit()`: Controls whether 1-bit signed binary fields
//!   fail validation or accept `{-1, 0, 1}` for Daffodil TDML compatibility.
//! - `self.has_ovc(term)`: Relaxes signed integer bit-field upper bounds to `2^bits - 1` so
//!   `dfdl:outputValueCalc` expressions producing unsigned bit patterns fit in signed containers.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Length and simple types)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary number representation)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary float representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean representation)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 representations)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Binary representation properties)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparsing)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in primitive datatypes)

extern crate alloc;
use alloc::vec::Vec;

use super::super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::semantic::{ExprOrigin, SemanticTerm};
use crate::schema::types::{
    BinaryCalendarRep, BinaryFloatRep, BinaryNumberRep, LengthKind, LengthUnits,
};

/// Returns `true` when an already-coerced scalar value fits cleanly inside a fixed `bits`
/// binary slot without triggering range-overflow or 1-bit signed integer errors.
///
/// Used by pre-unparse planning and fast-path checks to confirm whether a scalar `DfdlValue`
/// matches both the expected `DfdlSimpleType` variant and the exact bit-width bounds before
/// committing bits to the output stream.
///
/// # Arguments
///
/// - `val`: Coerced scalar value to inspect.
/// - `simple_type`: Schema simple type assigned to the target element.
/// - `bits`: Target binary field width in bits (0-based counts are handled by integer helpers;
///   floats require 32, doubles require 64, booleans require `1..=32`).
/// - `is_ovc`: `true` if the element uses `dfdl:outputValueCalc`, allowing signed fields to
///   accept unsigned bit-pattern magnitudes up to `2^bits - 1`.
/// - `disallow_1bit_signed`: When `true`, 1-bit signed binary integers are rejected to enforce
///   strict two's-complement sign-bit rules.
///
/// # Returns
///
/// `true` if `val` conforms to `simple_type` and fits within `bits` without error; `false`
/// for mismatched variants, out-of-range magnitudes, or non-numeric/non-boolean simple types.
///
/// # Bit-Width Rules by Type
///
/// - `Float`: requires exactly `32` bits (ignores `is_ovc` and `disallow_1bit_signed`).
/// - `Double`: requires exactly `64` bits (ignores `is_ovc` and `disallow_1bit_signed`).
/// - `Boolean`: requires `1..=32` bits (all boolean values fit any valid bit slot).
/// - `Byte` / `Short` / `Int` / `Long` and `Unsigned*`: delegated to `check_binary_int_fits_bits`,
///   inverting `disallow_1bit_signed` into `allow_1bit_signed` and forwarding `is_ovc` so
///   outputValueCalc bit-fields accept unsigned bit-pattern upper bounds.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
pub(crate) fn binary_value_fits_exact_bits(
    val: &DfdlValue,
    simple_type: crate::infoset::DfdlSimpleType,
    bits: usize,
    is_ovc: bool,
    disallow_1bit_signed: bool,
) -> bool {
    use crate::infoset::DfdlSimpleType;
    match simple_type {
        // IEEE/IBM390 single-precision floats are strictly 32 bits.
        DfdlSimpleType::Float => matches!(val, DfdlValue::Float(_)) && bits == 32,
        // IEEE/IBM390 double-precision floats are strictly 64 bits.
        DfdlSimpleType::Double => matches!(val, DfdlValue::Double(_)) && bits == 64,
        // Binary xs:boolean supports explicit bit lengths in the inclusive range 1..=32.
        DfdlSimpleType::Boolean => matches!(val, DfdlValue::Boolean(_)) && (1..=32).contains(&bits),
        // All 8-to-64-bit signed and unsigned integer simple types delegate to range checking.
        DfdlSimpleType::Byte
        | DfdlSimpleType::Short
        | DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::UnsignedByte
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedLong => check_binary_int_fits_bits(
            val,
            bits,
            !disallow_1bit_signed,
            is_ovc,
        )
        .is_ok(),
        // Other simple types (strings, decimals, hexBinary, calendars) are not fixed-slot scalars here.
        _ => false,
    }
}

/// Verifies that a binary integer `val` fits in an explicit `bits`-bit two's-complement or
/// unsigned field when `bits < 64`.
///
/// Fields with `bits == 0` or `bits >= 64` bypass narrow bit-width clamping here because zero-bit
/// length validation is handled separately in `validate_binary_value_constraints` and all Rust
/// primitive integers (`u8`..`u64`, `i8`..`i64`) fit within 64 bits.
///
/// # Arguments
///
/// - `val`: Scalar `DfdlValue` to validate. Non-integer variants pass through as `Ok(())`.
/// - `bits`: Target field width in bits.
/// - `allow_1bit_signed`: Permits values in `-1..=1` when `bits == 1` on signed integer types.
/// - `allow_unsigned_ovc`: Relaxes the signed upper bound to `2^bits - 1` for OVC fields.
///
/// # Returns
///
/// `Ok(())` when `val` can be represented in `bits` bits.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `val` exceeds the signed or unsigned representable range
/// for the given bit width.
///
/// # Signedness & Range Semantics
///
/// - Unsigned variants (`UnsignedByte`..`UnsignedLong`) widen to `u64` and enforce `[0, 2^bits - 1]`.
/// - Signed variants (`Byte`..`Long`) widen to `i128` and enforce `[-2^(bits-1), 2^(bits-1) - 1]`,
///   with optional 1-bit (`-1..=1`) and OVC unsigned-upper-bound (`2^bits - 1`) relaxations.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
fn check_binary_int_fits_bits(
    val: &DfdlValue,
    bits: usize,
    allow_1bit_signed: bool,
    allow_unsigned_ovc: bool,
) -> DFDLResult<()> {
    // 0-bit errors are checked elsewhere; >= 64 bits always accommodates any <= 64-bit integer.
    if bits == 0 || bits >= 64 {
        return Ok(());
    }
    match val {
        // Unsigned integers: widen to u64 and check against [0, 2^bits - 1].
        DfdlValue::UnsignedByte(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedShort(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedInt(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedLong(v) => check_unsigned_range(*v, bits, val),
        // Signed integers: widen to i128 to avoid overflow when computing 2^(bits-1) bounds.
        DfdlValue::Byte(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Short(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Int(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Long(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        // Non-integer variants are validated by their dedicated unparse paths.
        _ => Ok(()),
    }
}

/// Validates that an unsigned integer `v` does not exceed the maximum value `2^bits - 1`
/// representable in a `bits`-wide unsigned binary field.
///
/// # Arguments
///
/// - `v`: Unsigned magnitude promoted to `u64`.
/// - `bits`: Target field width in bits (`1..64` expected from caller).
/// - `val`: Original `DfdlValue` reference used only for diagnostic error formatting.
///
/// # Returns
///
/// `Ok(())` if `v <= 2^bits - 1`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` when `v` exceeds the `bits`-bit unsigned maximum.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
fn check_unsigned_range(v: u64, bits: usize, val: &DfdlValue) -> DFDLResult<()> {
    // Use checked_shl so bits == 64 safely falls back to u64::MAX without shift overflow.
    // For bits in 1..=63, `(1u64 << bits) - 1` yields the exact inclusive maximum.
    let max = 1_u64.checked_shl(bits as u32).map_or(u64::MAX, |p| p.saturating_sub(1));
    // Reject unsigned values exceeding the `bits`-bit capacity.
    if v > max {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Value {} cannot fit in unsigned binary number {} bit(s)",
                val, bits
            ),
        ));
    }
    Ok(())
}

/// Validates that a signed integer `v` fits within a `bits`-bit two's-complement binary field.
///
/// Normally checks `[-2^(bits-1), 2^(bits-1) - 1]`, with two compatibility extensions:
/// 1. When `bits == 1` and `allow_1bit_signed` is `true`, values in `-1..=1` are accepted.
/// 2. When `allow_unsigned_ovc` is `true`, the upper bound expands to `2^bits - 1` so signed
///    `dfdl:outputValueCalc` bit-fields can hold unsigned bit-mask values.
///
/// # Arguments
///
/// - `v`: Signed integer promoted to `i128` for overflow-free bound arithmetic.
/// - `bits`: Target field width in bits (`1..64` expected from caller).
/// - `allow_1bit_signed`: Enables 1-bit signed values (`-1`, `0`, `1`).
/// - `allow_unsigned_ovc`: Expands upper bound to `2^bits - 1` for OVC elements.
/// - `val`: Original `DfdlValue` reference used for error reporting.
///
/// # Returns
///
/// `Ok(())` when `v` lies within the permitted signed range.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `v` falls outside the allowed range.
///
/// # Edge Cases
///
/// - When `bits == 1` and `allow_1bit_signed` is `true`, values in `-1..=1` pass; when
///   `allow_1bit_signed` is `false`, `validate_binary_value_constraints` rejects 1-bit signed
///   fields before reaching this check.
/// - `bits >= 64` is filtered out by `check_binary_int_fits_bits`, so `bits` here is strictly
///   in `1..=63`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
fn check_signed_range(
    v: i128,
    bits: usize,
    allow_1bit_signed: bool,
    allow_unsigned_ovc: bool,
    val: &DfdlValue,
) -> DFDLResult<()> {
    // 1-bit signed fields accept {-1, 0, 1} when permitted by schema/tunable settings.
    if bits == 1 && allow_1bit_signed {
        if (-1..=1).contains(&v) {
            return Ok(());
        }
    } else {
        // Compute half = 2^(bits - 1) in i128 so min = -2^(bits-1) never overflows.
        let half = 1_i128.checked_shl((bits.saturating_sub(1)) as u32).unwrap_or(i128::MAX);
        let min = 0_i128.saturating_sub(half);
        // OVC elements may carry unsigned bit patterns up to 2^bits - 1 in a signed integer type.
        // Compute upper bound 2^(bits-1) - 1 or 2^bits - 1 (OVC) without signed overflow.
        let max = if allow_unsigned_ovc {
            1_i128
                .checked_shl(bits as u32)
                .unwrap_or(i128::MAX)
                .saturating_sub(1)
        } else {
            half.saturating_sub(1)
        };
        // Accept values within [min, max] inclusive.
        if v >= min && v <= max {
            return Ok(());
        }
    }
    // Format diagnostic matching Daffodil's signed binary range error text.
    Err(DFDLError::new(
        DFDLErrorKind::Unparse,
        &alloc::format!(
            "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
            val, bits
        ),
    ))
}

impl<'a> UnparserEngine<'a> {
    /// Resolves the effective `dfdl:binaryFloatRep` for `term`, evaluating dynamic DFDL
    /// expressions when present or falling back to the static schema property.
    ///
    /// # Arguments
    ///
    /// - `term`: Semantic term whose binary float representation is queried.
    ///
    /// # Returns
    ///
    /// Resolved [`BinaryFloatRep`] (`Ieee` or `Ibm390Hex`), defaulting to `BinaryFloatRep::Ieee`
    /// when no binary format properties are attached.
    ///
    /// # Errors
    ///
    /// Returns an evaluation or schema-definition error if the dynamic DFDL expression fails to
    /// evaluate or produces an unrecognized `binaryFloatRep` keyword.
    ///
    /// # Evaluation Details
    ///
    /// Dynamic expressions are evaluated with the term's in-scope XML namespace bindings from
    /// `term_origin_namespaces` and an expression context optionally carrying the full current
    /// infoset path (`ast.needs_full_current_path()`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL expressions)
    fn resolve_binary_float_rep(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<BinaryFloatRep> {
        let origin = ExprOrigin::DynamicProperty("binaryFloatRep");
        // Evaluate compiled XPath/DFDL expression if `binaryFloatRep` is dynamic.
        if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
            let schema = self.schema;
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, origin);
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            let s = alloc::format!("{}", val);
            crate::expr::properties::parse_binary_float_rep(&s)
        } else {
            // Otherwise read the static property (defaults to IEEE-754 if omitted).
            Ok(term
                .binary_format(self.schema)
                .map(|b| b.binary_float_rep)
                .unwrap_or_default())
        }
    }

    /// Validates constraints and dispatches binary unparsing guided by [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan)
    /// when a simple type or precomputed plan is available.
    ///
    /// Resolves effective signedness, virtual decimal point, explicit bit length, and byte-swap
    /// requirements, validates framing and range constraints via
    /// `validate_binary_value_constraints`, handles nibble-packed representations (`packed`,
    /// `ibm4690Packed`, `bcd`), and finally dispatches to the type-specific writer.
    ///
    /// # Arguments
    ///
    /// - `precomputed_plan`: Optional compile-time [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan)
    ///   accelerating dispatch for packed/BCD representations.
    /// - `val`: Coerced scalar [`DfdlValue`] from the infoset.
    /// - `term`: Schema [`SemanticTerm`] supplying framing, length, and binary format properties.
    /// - `simple_type`: Optional resolved `DfdlSimpleType` used to refine signedness and virtual
    ///   decimal point semantics when `val` alone is ambiguous (e.g., `xs:integer` vs `xs:nonNegativeInteger`).
    ///
    /// # Returns
    ///
    /// `Ok(())` once the binary representation has been written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for illegal static framing combinations or
    /// `DFDLErrorKind::Unparse` for runtime length mismatches, value overflows, or invalid
    /// calendar/float values.
    ///
    /// # Dispatch Sequence
    ///
    /// 1. Extracts `dfdl:decimalSigned`, `dfdl:binaryDecimalVirtualPoint`, and effective `lengthKind`.
    /// 2. Resolves any explicit or prefixed length into `requested_bits_opt` (in bits).
    /// 3. Computes `eff_signed`, `eff_vp`, and whether length errors map to `Unparse` vs
    ///    `SchemaDefinition`.
    /// 4. Runs `validate_binary_value_constraints` before touching `self.writer`.
    /// 5. Routes `packed`, `ibm4690Packed`, and `bcd` representations to
    ///    `try_unparse_binary_nibble_packed`.
    /// 6. Computes `eff_byte_order` and `needs_byte_swap` (`LittleEndian` + `MostSignificantBitFirst`)
    ///    and dispatches by `DfdlValue` variant.
    ///
    /// # Supported `DfdlValue` Variants
    ///
    /// - Signed/unsigned 8-to-64-bit integers: defaults to 8/16/32/64 bits when `requested_bits_opt`
    ///   is `None`.
    /// - `Boolean`: defaults to 32 bits when `requested_bits_opt` is `None`.
    /// - `Float` / `Double`: strictly 32 / 64 bits in IEEE-754 or IBM 390 hex format.
    /// - `HexBinary` / `String`: raw/hex/padded binary octet emission.
    /// - `Decimal`: arbitrary-width or compact two's-complement decimal with virtual point scaling.
    /// - `DateTime` / `Date` / `Time`: formatted via stack-allocated `IsoStackBuf` to binary calendar.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
    pub(crate) fn unparse_binary_value_with_plan(
        &mut self,
        precomputed_plan: Option<&crate::schema::semantic::PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        use crate::schema::semantic::PhysicalCodecPlan;

        // Extract schema binary format defaults: decimalSigned defaults to true, virtual point to 0.
        let bf_opt = term.binary_format(self.schema);
        let decimal_signed = bf_opt.is_none_or(|b| b.decimal_signed);
        let virtual_point = bf_opt.map_or(0, |b| b.binary_decimal_virtual_point);
        let eff_len_kind = self.eff_length_kind(term);

        // Determine if the element is xs:string (either by schema type or dynamic value fallback).
        let is_string_type = simple_type == Some(crate::infoset::DfdlSimpleType::String)
            || (simple_type.is_none() && matches!(val, DfdlValue::String(_)));
        // Convert explicit/prefixed length to bits; `Characters` is converted to bytes here so
        // `validate_binary_value_constraints` can reject it cleanly for non-string types.
        let requested_bits_opt = self.resolve_explicit_length(term)?.map(|len| match term.framing.length_units {
            LengthUnits::Bits => len,
            LengthUnits::Bytes | LengthUnits::Characters => len.saturating_mul(8),
        });
        // Resolve effective signedness: unsigned integer XSD types are always unsigned regardless
        // of `dfdl:decimalSigned`, while `xs:decimal`/`xs:integer` follow `decimal_signed`.
        let eff_signed = match simple_type {
            Some(st) => crate::util::effective_binary_signed(st, decimal_signed),
            None => match val {
                // Unsigned primitives override any schema `decimalSigned` flag.
                DfdlValue::UnsignedByte(_)
                | DfdlValue::UnsignedShort(_)
                | DfdlValue::UnsignedInt(_)
                | DfdlValue::UnsignedLong(_) => false,
                // Signed primitives are always signed.
                DfdlValue::Byte(_)
                | DfdlValue::Short(_)
                | DfdlValue::Int(_)
                | DfdlValue::Long(_) => true,
                // Untyped/decimal values inherit `decimal_signed`.
                _ => decimal_signed,
            },
        };
        // Integer simple types ignore `binaryDecimalVirtualPoint` (effective virtual point = 0).
        let eff_vp = match simple_type {
            Some(st) => crate::util::effective_virtual_point(st, virtual_point),
            None => virtual_point,
        };
        // Dynamic length expressions and prefixed lengths defer length errors to Unparse time
        // rather than reporting static Schema Definition Errors.
        let runtime_or_prefixed_len = eff_len_kind == LengthKind::Prefixed
            || self.schema.term_expr_ast(term.id, ExprOrigin::Length).is_some();
        // Select error kind and diagnostic message prefix consistently across all downstream checks.
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Unparse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        let rt_len_prefix = if runtime_or_prefixed_len {
            "Unparse Error"
        } else {
            "Schema Definition Error"
        };

        // Run upfront framing, length-unit, and integer bit-range checks before emitting any bits.
        self.validate_binary_value_constraints(
            val,
            term,
            simple_type,
            is_string_type,
            requested_bits_opt,
            eff_signed,
            rt_len_err_kind,
            rt_len_prefix,
        )?;

        // Fast-path: when a precomputed plan specifies Packed or BCD, go directly to nibble packing.
        if let Some(plan) = precomputed_plan {
            if matches!(
                plan,
                PhysicalCodecPlan::BinaryPacked { .. } | PhysicalCodecPlan::BinaryBcd { .. }
            ) {
                // Plan already guarantees a nibble-packed representation; ignore boolean return.
                let _ = self.try_unparse_binary_nibble_packed(
                    val,
                    term,
                    requested_bits_opt,
                    eff_vp,
                    eff_signed,
                    rt_len_err_kind,
                )?;
                return Ok(());
            }
        } else if matches!(
            val,
            DfdlValue::Byte(_)
                | DfdlValue::Short(_)
                | DfdlValue::Int(_)
                | DfdlValue::Long(_)
                | DfdlValue::UnsignedByte(_)
                | DfdlValue::UnsignedShort(_)
                | DfdlValue::UnsignedInt(_)
                | DfdlValue::UnsignedLong(_)
                | DfdlValue::Decimal(_)
        ) && self.try_unparse_binary_nibble_packed(
            val,
            term,
            requested_bits_opt,
            eff_vp,
            eff_signed,
            rt_len_err_kind,
        )? {
            // Without a plan, check whether the term's `binaryNumberRep` is Packed/IBM4690/BCD.
            return Ok(());
        }

        // Compute byte order and whether multi-byte values require pre-write byte swapping.
        let eff_byte_order = self.eff_byte_order(term);
        // Only MSBF + littleEndian needs byte swapping; LSBF writers handle LE natively.
        let needs_byte_swap = crate::kernel::shared::binary_scalar::needs_byte_swap_unparse(
            eff_byte_order,
            term.framing.bit_order,
        );

        match val {
            // Signed 32-bit integer (default 32 bits; zero-extend u32 pattern so bit-masking is clean).
            DfdlValue::Int(v) => {
                // Resolve explicit bit width or fall back to standard 32-bit xs:int width.
                let bits = requested_bits_opt.unwrap_or(32);
                self.write_ordered_binary_int((*v as u32) as u64, bits, needs_byte_swap)
            }
            // Signed 64-bit integer (default 64 bits; handle 32-bit narrowing mask and LE swap).
            DfdlValue::Long(v) => {
                // Resolve explicit bit width or fall back to standard 64-bit xs:long width.
                let bits = requested_bits_opt.unwrap_or(64);
                let raw_u64 = *v as u64;
                // Reorder LE bytes or mask upper 32 bits when narrowing a 64-bit value into 32 bits.
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else if bits == 32 {
                    // Clear upper 32 sign-extended bits when writing a 32-bit field in big-endian.
                    raw_u64 & 0xFFFF_FFFF
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            // Signed 16-bit integer (default 16 bits; cast via u16 to keep upper bits zero).
            DfdlValue::Short(v) => {
                let bits = requested_bits_opt.unwrap_or(16);
                self.write_ordered_binary_int((*v as u16) as u64, bits, needs_byte_swap)
            }
            // Signed 8-bit integer: single-byte or sub-byte width, so byte swapping never applies.
            DfdlValue::Byte(v) => self
                .writer
                .write_bits((*v as u8) as u64, requested_bits_opt.unwrap_or(8)),
            // Unsigned 32-bit integer (default 32 bits when lengthKind="implicit").
            DfdlValue::UnsignedInt(v) => {
                let bits = requested_bits_opt.unwrap_or(32);
                self.write_ordered_binary_int(*v as u64, bits, needs_byte_swap)
            }
            // Unsigned 64-bit integer (default 64 bits when lengthKind="implicit").
            DfdlValue::UnsignedLong(v) => {
                let bits = requested_bits_opt.unwrap_or(64);
                self.write_ordered_binary_int(*v, bits, needs_byte_swap)
            }
            // Unsigned 16-bit integer (default 16 bits when lengthKind="implicit").
            DfdlValue::UnsignedShort(v) => {
                let bits = requested_bits_opt.unwrap_or(16);
                self.write_ordered_binary_int(*v as u64, bits, needs_byte_swap)
            }
            // Unsigned 8-bit integer: single-byte or sub-byte width, so byte swapping never applies.
            DfdlValue::UnsignedByte(v) => self
                .writer
                .write_bits(*v as u64, requested_bits_opt.unwrap_or(8)),
            // Binary boolean (default 32 bits per DFDL §12.3.7).
            DfdlValue::Boolean(b) => self.unparse_binary_boolean(
                *b,
                term,
                requested_bits_opt.unwrap_or(32),
                needs_byte_swap,
                rt_len_err_kind,
                rt_len_prefix,
            ),
            // 32-bit binary float (IEEE-754 or IBM 390 hex).
            DfdlValue::Float(f) => self.unparse_binary_float32(
                *f,
                term,
                requested_bits_opt,
                needs_byte_swap,
                rt_len_err_kind,
                rt_len_prefix,
            ),
            // 64-bit binary double (IEEE-754 or IBM 390 hex).
            DfdlValue::Double(d) => self.unparse_binary_float64(
                *d,
                term,
                requested_bits_opt,
                needs_byte_swap,
                rt_len_err_kind,
                rt_len_prefix,
            ),
            // Opaque binary blob (`xs:hexBinary`).
            DfdlValue::HexBinary(b) => {
                self.unparse_binary_hex_binary(b, term, requested_bits_opt)
            }
            // String value unparsed under binary representation (hex bytes, numeric, or raw bytes).
            DfdlValue::String(s) => {
                self.unparse_binary_string(s, requested_bits_opt, needs_byte_swap)
            }
            // Arbitrary-precision decimal/integer value in two's-complement binary representation.
            DfdlValue::Decimal(s) => self.unparse_binary_decimal(
                s,
                term,
                requested_bits_opt,
                eff_vp,
                eff_signed,
                eff_byte_order,
                needs_byte_swap,
            ),
            // Calendar `xs:dateTime`: format canonical ISO string into stack buffer and encode.
            DfdlValue::DateTime(dt) => {
                let mut cal_buf = crate::infoset::IsoStackBuf::new();
                self.unparse_binary_calendar_val(val, dt.as_str_in(&mut cal_buf), term)
            }
            // Calendar `xs:date`: format canonical ISO date into stack buffer and encode.
            DfdlValue::Date(d) => {
                let mut cal_buf = crate::infoset::IsoStackBuf::new();
                self.unparse_binary_calendar_val(val, d.as_str_in(&mut cal_buf), term)
            }
            // Calendar `xs:time`: format canonical ISO time into stack buffer and encode.
            DfdlValue::Time(t) => {
                let mut cal_buf = crate::infoset::IsoStackBuf::new();
                self.unparse_binary_calendar_val(val, t.as_str_in(&mut cal_buf), term)
            }
        }
    }

    /// Validates framing properties, length-unit compatibility, and bit-width bounds prior to
    /// emitting a binary scalar value.
    ///
    /// Enforces DFDL 1.0 representation constraints including:
    /// - Rejecting `dfdl:lengthUnits="characters"` for non-string binary elements with `Explicit`
    ///   or `Prefixed` length.
    /// - Rejecting `lengthKind="delimited"` and `"endOfParent"` for binary numbers (`binary`),
    ///   floats, and booleans.
    /// - Rejecting `lengthKind="pattern"` for binary elements other than `xs:string` and
    ///   `xs:hexBinary`.
    /// - Checking minimum and maximum bit-widths for `BinaryNumberRep::Binary` integers and
    ///   verifying that the scalar value fits within the target bit-field.
    ///
    /// # Arguments
    ///
    /// - `val`: Coerced scalar value to validate.
    /// - `term`: Schema [`SemanticTerm`] owning the framing and binary format properties.
    /// - `simple_type`: Optional resolved `DfdlSimpleType` for the element.
    /// - `is_string_type`: `true` if the element is typed as `xs:string` (or untyped string).
    /// - `requested_bits_opt`: Resolved explicit or prefixed length converted to bits, if any.
    /// - `eff_signed`: Effective signedness after combining XSD type signedness and
    ///   `dfdl:decimalSigned`.
    /// - `rt_len_err_kind`: Error kind (`Unparse` for runtime/prefixed lengths,
    ///   `SchemaDefinition` for static lengths) applied to bit-length violations.
    /// - `rt_len_prefix`: Diagnostic message prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` if all static schema and runtime value constraints hold.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for disallowed `lengthKind`/`lengthUnits`
    /// combinations, or `rt_len_err_kind` / `DFDLErrorKind::Unparse` when bit lengths or scalar
    /// magnitudes are out of range.
    ///
    /// # Error Classification
    ///
    /// Errors from `lengthKind="explicit"` with static integer lengths map to
    /// `DFDLErrorKind::SchemaDefinition`, whereas errors from `lengthKind="prefixed"` or dynamic
    /// DFDL length expressions map to `DFDLErrorKind::Unparse` (`rt_len_err_kind`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthUnits`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Length and simple types)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary integer bit lengths)
    #[allow(clippy::too_many_arguments)]
    fn validate_binary_value_constraints(
        &self,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
        is_string_type: bool,
        requested_bits_opt: Option<usize>,
        eff_signed: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        let bin_num_rep = term
            .binary_format(self.schema)
            .map_or(BinaryNumberRep::Binary, |b| b.binary_number_rep);
        // DFDL §12.3.5: lengthUnits="characters" applies only to text or string representations.
        if !is_string_type
            && term.framing.length_units == LengthUnits::Characters
            && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Prefixed)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed with non-string binary representation",
            ));
        }
        // DFDL §12.3.1: Binary numbers (`binary`), floats, and booleans cannot be delimited or endOfParent.
        if matches!(
            eff_len_kind,
            LengthKind::Delimited | LengthKind::EndOfParent
        ) {
            // Identify numeric elements via either resolved XSD type or runtime `DfdlValue` variant.
            let is_bin_num = simple_type.is_some_and(crate::util::is_binary_number_type)
                || matches!(
                    val,
                    DfdlValue::Byte(_)
                        | DfdlValue::Short(_)
                        | DfdlValue::Int(_)
                        | DfdlValue::Long(_)
                        | DfdlValue::UnsignedByte(_)
                        | DfdlValue::UnsignedShort(_)
                        | DfdlValue::UnsignedInt(_)
                        | DfdlValue::UnsignedLong(_)
                        | DfdlValue::Decimal(_)
                );
            // Packed/BCD numbers CAN be delimited or endOfParent; only `BinaryNumberRep::Binary` is banned.
            let disallow = matches!(
                val,
                DfdlValue::Float(_) | DfdlValue::Double(_) | DfdlValue::Boolean(_)
            ) || (is_bin_num && bin_num_rep == BinaryNumberRep::Binary);
            if disallow {
                // Format human-readable `lengthKind` name for the schema diagnostic.
                let lk_name = match eff_len_kind {
                    LengthKind::Delimited => "delimited",
                    _ => "endOfParent",
                };
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"{}\" is not allowed for binary number/float/boolean",
                        lk_name
                    ),
                ));
            }
        }
        // DFDL §12.3.1: lengthKind="pattern" in binary representation is restricted to string/hexBinary.
        if eff_len_kind == LengthKind::Pattern
            && !is_string_type
            && !matches!(val, DfdlValue::HexBinary(_))
            && simple_type != Some(crate::infoset::DfdlSimpleType::HexBinary)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"pattern\" is not allowed for non-string/hexBinary binary representation",
            ));
        }
        // Classify `val` against `eff_signed` so 0-bit and 1-bit minimum checks target the right sign mode.
        if bin_num_rep == BinaryNumberRep::Binary {
            if let Some(bits) = requested_bits_opt {
                // Unsigned binary integers/decimals require at least 1 bit.
                let is_unsigned_int = !eff_signed
                    && matches!(
                        val,
                        DfdlValue::UnsignedByte(_)
                            | DfdlValue::UnsignedShort(_)
                            | DfdlValue::UnsignedInt(_)
                            | DfdlValue::UnsignedLong(_)
                            | DfdlValue::Decimal(_)
                    );
                // Signed binary integers/decimals require at least 2 bits (unless 1-bit signed is enabled).
                let is_signed_int = eff_signed
                    && matches!(
                        val,
                        DfdlValue::Byte(_)
                            | DfdlValue::Short(_)
                            | DfdlValue::Int(_)
                            | DfdlValue::Long(_)
                            | DfdlValue::Decimal(_)
                    );

                // Unsigned binary numbers require at least 1 bit.
                if is_unsigned_int && bits == 0 {
                    let msg = alloc::format!(
                        "{}: unsigned binary number: minimum length is 1 bit(s), but {} out of range",
                        rt_len_prefix, bits
                    );
                    return Err(DFDLError::new(rt_len_err_kind, &msg));
                }

                // Signed binary numbers require >= 2 bits (sign + magnitude) unless 1-bit signed is allowed.
                if is_signed_int
                    && bits < 2
                    && (bits == 0 || self.schema.disallow_signed_integer_length_1bit())
                {
                    let msg = alloc::format!(
                        "{}: signed binary number: minimum length is 2 bit(s), but {} out of range",
                        rt_len_prefix, bits
                    );
                    return Err(DFDLError::new(rt_len_err_kind, &msg));
                }

                // Fixed-width integer types cannot have an explicit bit length wider than their XSD type.
                // Arbitrary-precision `Decimal` uses `(0, 0, "")` to bypass primitive width limits.
                let (min_bits, max_bits, type_name) = match val {
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => (1, 8, "Byte"),
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => (1, 16, "Short"),
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => (1, 32, "Int"),
                    DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) => (1, 64, "Long"),
                    _ => (0, 0, ""),
                };
                // Report bit-width violations using runtime or schema error kind depending on length source.
                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                    let msg = alloc::format!(
                        "{}: Length in bits {} out of range. Expected between {} and {} for {}",
                        rt_len_prefix, bits, min_bits, max_bits, type_name
                    );
                    return Err(DFDLError::new(rt_len_err_kind, &msg));
                }

                // TDML parity (P0-13 preserved): outputValueCalc2.tdml::ovcIgnoreOVCElem and
                // ovcAllowMissingOVCElem require signed OVC bit-fields to accept unsigned fit range.
                let has_ovc = self.has_ovc(term);
                check_binary_int_fits_bits(
                    val,
                    bits,
                    !self.schema.disallow_signed_integer_length_1bit(),
                    has_ovc,
                )?;
            }
        }
        Ok(())
    }

    /// Writes `bits` low-order bits of `raw_u64` to the output bitstream, reversing byte order
    /// first when `needs_byte_swap` is `true` (MSBF + little-endian).
    ///
    /// When `bits` is not a multiple of 8 on a little-endian MSBF stream,
    /// `crate::util::order_integer_bytes_unparse` reverses only the whole octets and shifts them
    /// above the trailing `bits % 8` partial bits so `BitWriter::write_bits` emits bytes in
    /// DFDL wire order.
    ///
    /// # Arguments
    ///
    /// - `raw_u64`: Right-aligned integer bit pattern to emit.
    /// - `bits`: Number of bits to write (`0..=64`).
    /// - `needs_byte_swap`: Whether multi-byte reordering for little-endian MSBF is required.
    ///
    /// # Returns
    ///
    /// `Ok(())` on successful bitstream write.
    ///
    /// # Errors
    ///
    /// Propagates any underlying `BitWriter` I/O or capacity error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
    pub(in crate::kernel::unparser) fn write_ordered_binary_int(
        &mut self,
        raw_u64: u64,
        bits: usize,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        // Reorder multi-byte little-endian fields before writing MSBF bits; otherwise emit as-is.
        let val_u64 = if needs_byte_swap {
            crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
        } else {
            raw_u64
        };
        self.writer.write_bits(val_u64, bits)
    }

    /// Attempts to unparse a numeric `val` using a nibble-packed representation (`packed`,
    /// `ibm4690Packed`, or `bcd`) when configured on `term`.
    ///
    /// Returns `Ok(false)` immediately when `term`'s `binaryNumberRep` is `Binary` (caller
    /// falls through to two's-complement integer/decimal unparsing). Otherwise scales `val`
    /// by `eff_vp`, rejects `lengthKind="implicit"` without explicit length, encodes sign and
    /// digit nibbles, and emits padded bytes/nibbles via `write_nibble_packed_bytes`.
    ///
    /// # Arguments
    ///
    /// - `val`: Numeric or decimal `DfdlValue` to serialize.
    /// - `term`: Schema [`SemanticTerm`] defining `binaryNumberRep` and packed sign codes.
    /// - `requested_bits_opt`: Explicit/prefixed bit width, if present.
    /// - `eff_vp`: Effective `dfdl:binaryDecimalVirtualPoint` (positive shifts left, negative shifts right).
    /// - `eff_signed`: Whether negative non-zero values are permitted (`dfdl:decimalSigned`).
    /// - `rt_len_err_kind`: Error kind for invalid bit-width constraints.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if handled by a nibble-packed encoding, or `Ok(false)` if `binaryNumberRep`
    /// is standard `binary`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for `lengthKind="implicit"` or invalid sign
    /// codes, or `DFDLErrorKind::Unparse` for negative values in unsigned/BCD fields or explicit
    /// length overflow.
    ///
    /// # Representation Parameters
    ///
    /// - `BinaryNumberRep::Packed`: minimum 8 bits (1 digit + 1 sign nibble), zero-padded (`0x00`),
    ///   honoring `dfdl:binaryPackedSignCodes` and `dfdl:decimalSigned`.
    /// - `BinaryNumberRep::Ibm4690Packed`: minimum 4 bits, `0xFF`/`0x0F` high-nibble padded,
    ///   rejects negative non-zero values when `eff_signed` is `false`.
    /// - `BinaryNumberRep::Bcd`: minimum 4 bits, `0x00` zero-padded, rejects negative non-zero
    ///   values with `DFDLErrorCode::BcdNegativeValue`.
    ///
    /// # Error Codes & Sign Handling
    ///
    /// Negative non-zero values on `BinaryNumberRep::Bcd` attach
    /// `DFDLErrorCode::BcdNegativeValue`, whereas `Ibm4690Packed` and `Packed` reject negative
    /// non-zero values only when `eff_signed` (`dfdl:decimalSigned`) is `false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
    fn try_unparse_binary_nibble_packed(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        eff_vp: i32,
        eff_signed: bool,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<bool> {
        let bf_opt = term.binary_format(self.schema);
        let rep = bf_opt.map_or(BinaryNumberRep::Binary, |b| b.binary_number_rep);
        // Bail out early if `binaryNumberRep` is standard two's-complement `binary`.
        let rep_name = match rep {
            BinaryNumberRep::Packed => "packed",
            BinaryNumberRep::Ibm4690Packed => "ibm4690Packed",
            BinaryNumberRep::Bcd => "bcd",
            _ => return Ok(false),
        };
        // Select scaling label for diagnostic messages.
        let scale_label = match rep {
            BinaryNumberRep::Packed => "packed decimal",
            BinaryNumberRep::Ibm4690Packed => "ibm4690 packed decimal",
            _ => "bcd",
        };
        // Convert integer/decimal to exact `(is_negative, scaled_ascii_digits)` without float rounding.
        let (is_neg, digits) = val_to_scaled_decimal_parts(val, eff_vp, scale_label)?;
        // Nibble-packed formats have no implicit bit length; lengthKind="implicit" is illegal.
        if self.eff_length_kind(term) == LengthKind::Implicit && requested_bits_opt.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryNumberRep=\"{}\"",
                    rep_name
                ),
            ));
        }
        match rep {
            BinaryNumberRep::Packed => {
                // IBM packed decimal: trailing sign nibble (C/D/F or custom), 0x00 zero-padding, >= 8 bits.
                let bytes = crate::util::encode_packed_decimal_with_signs(
                    &digits,
                    is_neg,
                    bf_opt.and_then(|b| b.binary_packed_sign_codes.as_deref()),
                    eff_signed,
                )?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    requested_bits_opt,
                    8,
                    0x00,
                    0x00,
                    "packed decimal",
                    rt_len_err_kind,
                )?;
            }
            BinaryNumberRep::Ibm4690Packed => {
                // IBM 4690 packed decimal: leading 'D' sign when negative, 'F' (0x0F) high-pad filler, >= 4 bits.
                if is_neg && digits != "0" && !eff_signed {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Negative value cannot be unparsed when dfdl:decimalSigned is 'no'",
                    ));
                }
                // Encode digits with optional leading 'D' sign and 'F' filler if nibble count is odd.
                let bytes = crate::util::encode_ibm4690_packed_digits(&digits, is_neg);
                self.write_nibble_packed_bytes(
                    &bytes,
                    requested_bits_opt,
                    4,
                    0xFF,
                    0x0F,
                    "IBM 4690 packed decimal",
                    rt_len_err_kind,
                )?;
            }
            BinaryNumberRep::Bcd => {
                // Unsigned BCD: strictly non-negative digits (negative zero normalizes to positive zero).
                if is_neg && digits != "0" {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: bcd only positive, cannot be negative: -{}",
                            digits
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::BcdNegativeValue));
                }
                // Encode BCD digit pairs without a sign nibble (`min_bytes = None` for minimal width).
                let bytes = crate::util::encode_bcd_digits(&digits, None)?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    requested_bits_opt,
                    4,
                    0x00,
                    0x00,
                    "BCD",
                    rt_len_err_kind,
                )?;
            }
            // Exhaustive fallback for `BinaryNumberRep::Binary` (already filtered above).
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Unparses a binary `xs:boolean` value into a `1..=32`-bit field using configured
    /// `dfdl:binaryBooleanTrueRep` and `dfdl:binaryBooleanFalseRep` bit patterns.
    ///
    /// # Arguments
    ///
    /// - `b`: Boolean value (`true` or `false`) from the infoset.
    /// - `term`: Schema [`SemanticTerm`] carrying boolean representation properties.
    /// - `bits`: Target field width in bits (must be in `1..=32`; implicit default is 32).
    /// - `needs_byte_swap`: Whether multi-byte little-endian MSBF swapping is required.
    /// - `rt_len_err_kind`: Error kind for out-of-range bit lengths.
    /// - `rt_len_prefix`: Error message prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the boolean bit pattern is written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `rt_len_err_kind` if `bits` is `0` or `> 32`, or `DFDLErrorKind::SchemaDefinition`
    /// if `binaryBooleanTrueRep` equals `binaryBooleanFalseRep` or cannot fit in `bits`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean representation)
    fn unparse_binary_boolean(
        &mut self,
        b: bool,
        term: &SemanticTerm,
        bits: usize,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        // DFDL §13.10 restricts binary boolean bit length to 1..=32.
        if bits == 0 || bits > 32 {
            return Err(DFDLError::new(
                rt_len_err_kind,
                &alloc::format!(
                    "{}: binary xs:boolean length in bits must be 1..=32, got {}",
                    rt_len_prefix, bits
                ),
            ));
        }
        let bf_opt = term.binary_format(self.schema);
        // Validate that true/false representation integers fit within `bits` (`NotSpecified` falls back to 1/0).
        let true_rep = crate::kernel::shared::binary_scalar::validate_binary_boolean_rep(
            bf_opt
                .map(|bf| bf.binary_boolean_true_rep)
                .unwrap_or(crate::schema::types::BinaryBooleanRep::NotSpecified),
            bits,
        )?;
        // Repeat validation for `dfdl:binaryBooleanFalseRep` against the same `bits` slot.
        let false_rep = crate::kernel::shared::binary_scalar::validate_binary_boolean_rep(
            bf_opt
                .map(|bf| bf.binary_boolean_false_rep)
                .unwrap_or(crate::schema::types::BinaryBooleanRep::NotSpecified),
            bits,
        )?;
        // Explicit true and false representations must be distinct to remain unambiguous.
        if let (Some(t), Some(f)) = (true_rep, false_rep) {
            if t == f {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
                ));
            }
        }
        // Map `b` to configured true/false pattern (or default 1/0) and write with byte order.
        let raw_val = crate::kernel::shared::binary_scalar::encode_binary_boolean_bits(
            b, bits, true_rep, false_rep,
        );
        self.write_ordered_binary_int(raw_val, bits, needs_byte_swap)
    }

    /// Unparses a 32-bit binary `xs:float` in IEEE-754 or IBM 390 hexadecimal float format.
    ///
    /// # Arguments
    ///
    /// - `f`: Single-precision floating-point value.
    /// - `term`: Schema [`SemanticTerm`] used to resolve `dfdl:binaryFloatRep`.
    /// - `requested_bits_opt`: Optional explicit bit length; if `Some(bits)`, must equal `32`.
    /// - `needs_byte_swap`: `true` to swap byte order for little-endian MSBF streams.
    /// - `rt_len_err_kind`: Error kind for non-32-bit length errors.
    /// - `rt_len_prefix`: Diagnostic prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after writing 32 bits to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `rt_len_err_kind` if `requested_bits_opt` is not `32`, or an `Unparse`/`SchemaDefinition`
    /// error if `binaryFloatRep` evaluation or IBM 390 encoding fails (e.g., NaN/Inf in IBM 390).
    ///
    /// # IBM 390 vs IEEE-754 Byte Order
    ///
    /// `encode_ibm390_f32` produces a big-endian 32-bit IBM hexadecimal float word, so `.swap_bytes()`
    /// is applied directly when `needs_byte_swap` is `true`, whereas `encode_ieee_float32_bits`
    /// handles byte swapping internally.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary float representation)
    fn unparse_binary_float32(
        &mut self,
        f: f32,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        // Binary xs:float is always 32 bits; any explicit length other than 32 is an error.
        if let Some(bits) = requested_bits_opt {
            if bits != 32 {
                let msg = alloc::format!(
                    "{}: binary xs:float must be 32 bits, got {} bits",
                    rt_len_prefix, bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
        }
        // Resolve `dfdl:binaryFloatRep` (may evaluate a dynamic DFDL expression).
        let bfr = self.resolve_binary_float_rep(term)?;
        let bits = match bfr {
            BinaryFloatRep::Ibm390Hex => {
                // Encode big-endian IBM 390 hex float word, swapping bytes if little-endian MSBF.
                let raw = crate::util::encode_ibm390_f32(f)?;
                if needs_byte_swap { raw.swap_bytes() } else { raw }
            }
            BinaryFloatRep::Ieee => {
                // Encode IEEE-754 single-precision bit pattern with optional MSBF little-endian byte swap.
                crate::kernel::shared::binary_scalar::encode_ieee_float32_bits(f, needs_byte_swap)
            }
        };
        self.writer.write_bits(bits as u64, 32)
    }

    /// Unparses a 64-bit binary `xs:double` in IEEE-754 or IBM 390 hexadecimal float format.
    ///
    /// # Arguments
    ///
    /// - `d`: Double-precision floating-point value.
    /// - `term`: Schema [`SemanticTerm`] used to resolve `dfdl:binaryFloatRep`.
    /// - `requested_bits_opt`: Optional explicit bit length; if `Some(bits)`, must equal `64`.
    /// - `needs_byte_swap`: `true` to swap byte order for little-endian MSBF streams.
    /// - `rt_len_err_kind`: Error kind for non-64-bit length errors.
    /// - `rt_len_prefix`: Diagnostic prefix matching `rt_len_err_kind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` after writing 64 bits to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `rt_len_err_kind` if `requested_bits_opt` is not `64`, or an `Unparse`/`SchemaDefinition`
    /// error if `binaryFloatRep` evaluation or IBM 390 encoding fails.
    ///
    /// # IBM 390 vs IEEE-754 Byte Order
    ///
    /// `encode_ibm390_f64` produces a big-endian 64-bit IBM hexadecimal float doubleword, so
    /// `.swap_bytes()` is applied directly when `needs_byte_swap` is `true`, whereas
    /// `encode_ieee_float64_bits` handles byte swapping internally.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary float representation)
    fn unparse_binary_float64(
        &mut self,
        d: f64,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        // Binary xs:double is always 64 bits; any explicit length other than 64 is an error.
        if let Some(bits) = requested_bits_opt {
            if bits != 64 {
                let msg = alloc::format!(
                    "{}: binary xs:double must be 64 bits, got {} bits",
                    rt_len_prefix, bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
        }
        // Resolve `dfdl:binaryFloatRep` (may evaluate a dynamic DFDL expression).
        let bfr = self.resolve_binary_float_rep(term)?;
        let bits = match bfr {
            BinaryFloatRep::Ibm390Hex => {
                // Encode big-endian IBM 390 hex float doubleword, swapping bytes if little-endian MSBF.
                let raw = crate::util::encode_ibm390_f64(d)?;
                if needs_byte_swap { raw.swap_bytes() } else { raw }
            }
            BinaryFloatRep::Ieee => {
                // Encode IEEE-754 double-precision bit pattern with optional MSBF little-endian byte swap.
                crate::kernel::shared::binary_scalar::encode_ieee_float64_bits(d, needs_byte_swap)
            }
        };
        self.writer.write_bits(bits, 64)
    }

    /// Unparses an opaque `xs:hexBinary` byte slice with support for sub-byte bit lengths,
    /// XSD length facets (`xs:length`, `xs:minLength`, `xs:maxLength`), and `dfdl:fillByte` padding.
    ///
    /// Handles two framing paths:
    /// 1. **Bit-granular explicit length** (`lengthKind="explicit"` with `lengthUnits="bits"`):
    ///    writes `target_bits / 8` full bytes (filling short payloads with `dfdl:fillByte`) and,
    ///    when `target_bits % 8 != 0`, validates that unused bits in the final payload byte are
    ///    zero according to `dfdl:bitOrder` before writing the remaining `rem_bits` bits.
    /// 2. **Byte-oriented lengths** (`Explicit` bytes, `Implicit`, `Delimited`, `Prefixed`,
    ///    `Pattern`, `EndOfParent`): checks maximum byte length against resolved `max_target`,
    ///    writes all payload bytes, and pads up to `pad_target` bytes using `dfdl:fillByte`.
    ///
    /// # Arguments
    ///
    /// - `b`: Raw byte payload of the `xs:hexBinary` element.
    /// - `term`: Schema [`SemanticTerm`] providing `lengthKind`, `lengthUnits`, XSD facets,
    ///   `bitOrder`, and `fillByte`.
    /// - `requested_bits_opt`: Resolved explicit or prefixed length in bits (unused on `Implicit`
    ///   or `Delimited` paths).
    ///
    /// # Returns
    ///
    /// `Ok(())` once payload and any required fill bytes/bits are written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for `lengthUnits="characters"` or `Implicit`
    /// without `xs:length`/`xs:maxLength`, or `DFDLErrorKind::Unparse` if `b` exceeds the target
    /// bit/byte limit or contains non-zero excess bits in a sub-byte tail.
    ///
    /// # Bit-Order Tail Semantics
    ///
    /// When `lengthKind="explicit"`, `lengthUnits="bits"`, and `target_bits % 8 != 0`:
    /// - Under `BitOrder::MostSignificantBitFirst`, the `rem_bits` active bits live in the high
    ///   bits of `b[full_bytes]`; the low `8 - rem_bits` bits must be zero.
    /// - Under `BitOrder::LeastSignificantBitFirst`, the `rem_bits` active bits live in the low
    ///   bits of `b[full_bytes]`; the high `8 - rem_bits` bits must be zero.
    ///
    /// # Padding & Fill Byte Resolution
    ///
    /// Fill bytes are resolved lazily via `self.eff_fill_byte_value(term)` only when the input
    /// blob is shorter than `pad_target` (or shorter than the explicit bit target), avoiding
    /// unnecessary expression evaluation on exact-length payloads.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthUnits`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Opaque `xs:hexBinary` length)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Opaque representation)
    fn unparse_binary_hex_binary(
        &mut self,
        b: &[u8],
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        // Bit-granular explicit hexBinary path: supports non-byte-multiple bit counts.
        if eff_len_kind == LengthKind::Explicit && term.framing.length_units == LengthUnits::Bits {
            if let Some(target_bits) = requested_bits_opt {
                // Maximum byte slice length that can possibly fit within `target_bits` (rounded up).
                let max_bytes = target_bits.div_ceil(8);
                if b.len() > max_bytes {
                    let actual_bits = b.len().saturating_mul(8);
                    let msg = alloc::format!(
                        "Unparse Error: Blob length {} bits exceeds {} bits",
                        actual_bits, target_bits
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                // Split `target_bits` into whole 8-bit octets and trailing `0..7` bits.
                let full_bytes = target_bits.checked_div(8).unwrap_or(0);
                let rem_bits = target_bits.checked_rem(8).unwrap_or(0);
                // Resolve fill byte only when payload is shorter than the target bit field.
                let need_fill = b.len() < full_bytes || (rem_bits > 0 && b.len() <= full_bytes);
                let fill = if need_fill {
                    self.eff_fill_byte_value(term)?
                } else {
                    0
                };
                // Emit complete 8-bit octets, substituting `fill` if `b` ends early.
                for i in 0..full_bytes {
                    let byte_val = b.get(i).copied().map_or(fill, u64::from);
                    self.writer.write_bits(byte_val, 8)?;
                }
                // Emit partial tail bits (1..=7) if `target_bits` is not a byte multiple.
                if rem_bits > 0 {
                    if let Some(&tail_byte) = b.get(full_bytes) {
                        // Excess bits outside the active `rem_bits` slice must be zero to prevent silent truncation.
                        let unused_bits_nonzero =
                            if term.framing.bit_order == BitOrder::MostSignificantBitFirst {
                                // In MSBF, active bits occupy the upper `rem_bits`; unused bits are the low `(8 - rem_bits)`.
                                let unused_mask = 1u8
                                    .checked_shl(8u32.saturating_sub(rem_bits as u32))
                                    .unwrap_or(0)
                                    .wrapping_sub(1);
                                (tail_byte & unused_mask) != 0
                            } else {
                                // In LSBF, active bits occupy the low `rem_bits`; unused bits are the upper `(8 - rem_bits)`.
                                tail_byte.checked_shr(rem_bits as u32).unwrap_or(0) != 0
                            };
                        // Reject non-zero excess bits with the full byte-aligned blob bit count.
                        if unused_bits_nonzero {
                            let actual_bits = full_bytes.saturating_mul(8).saturating_add(8);
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Blob length {} bits has non-zero excess bits beyond {} bits",
                                    actual_bits, target_bits
                                ),
                            ));
                        }
                    }
                    // Extract active `rem_bits` right-aligned into `u64` for `BitWriter::write_bits`.
                    let raw_tail = b.get(full_bytes).copied().unwrap_or(fill as u8);
                    let tail_bits = if term.framing.bit_order == BitOrder::MostSignificantBitFirst {
                        // Shift down so the top `rem_bits` align to the LSB of `u64`.
                        let shift = 8usize.saturating_sub(rem_bits);
                        u64::from(raw_tail >> shift)
                    } else {
                        // Mask out upper bits so the bottom `rem_bits` pass through directly.
                        let mask = 1u8
                            .checked_shl(rem_bits as u32)
                            .unwrap_or(0)
                            .wrapping_sub(1);
                        u64::from(raw_tail & mask)
                    };
                    self.writer.write_bits(tail_bits, rem_bits)?;
                }
                return Ok(());
            }
        }
        // DFDL §12.3.5: lengthUnits="characters" is invalid for xs:hexBinary.
        if term.framing.length_units == LengthUnits::Characters
            && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Prefixed)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthUnits 'characters' is not allowed for xs:hexBinary",
            ));
        }
        // Determine `(max_target_bytes, pad_target_bytes)` from lengthKind and XSD facets.
        let (max_target, pad_target) = if eff_len_kind == LengthKind::Explicit {
            // Explicit non-bit-tail lengths (or fallback): round bit units up to full bytes.
            let resolved = self.resolve_explicit_length(term)?.map(|target_len| {
                match term.framing.length_units {
                    LengthUnits::Bits => target_len.div_ceil(8),
                    _ => target_len,
                }
            });
            (resolved, resolved)
        } else if eff_len_kind == LengthKind::Implicit {
            // Implicit xs:hexBinary requires xs:length or xs:maxLength to bound byte count.
            let max_t = self
                .eff_facets_length(term)
                .or_else(|| self.eff_facets_max_length(term));
            if max_t.is_none() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:hexBinary with lengthKind='implicit' requires xs:length or xs:maxLength facet",
                ));
            }
            // Pad up to `xs:length`/`xs:maxLength` (or `xs:minLength` if ever distinct).
            let pad_t = max_t.or_else(|| self.eff_facets_min_length(term));
            (max_t, pad_t)
        } else if matches!(
            eff_len_kind,
            LengthKind::Delimited | LengthKind::Prefixed | LengthKind::Pattern | LengthKind::EndOfParent
        ) {
            // Variable-length hexBinary may still pad short blobs to xs:minLength or xs:length.
            (
                None,
                self.eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term)),
            )
        } else {
            // Unbounded / unspecified lengthKind imposes no max or pad target.
            (None, None)
        };
        // Reject blobs exceeding the maximum permitted byte length.
        if let Some(max_t) = max_target {
            if b.len() > max_t {
                let actual_bits = b.len().saturating_mul(8);
                // Report exact bit count from explicit length when `lengthUnits="bits"`.
                let target_bits = match (eff_len_kind, term.framing.length_units) {
                    (LengthKind::Explicit, LengthUnits::Bits) => self
                        .resolve_explicit_length(term)?
                        .unwrap_or(max_t.saturating_mul(8)),
                    _ => max_t.saturating_mul(8),
                };
                let msg = alloc::format!(
                    "Unparse Error: Blob length {} bits exceeds {} bits",
                    actual_bits, target_bits
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        // Write payload octets followed by any required fill bytes.
        for &byte in b {
            self.writer.write_bits(byte as u64, 8)?;
        }
        // Pad short `xs:hexBinary` payloads up to `pad_target` bytes using resolved `dfdl:fillByte`.
        if let Some(pad_t) = pad_target {
            if b.len() < pad_t {
                let fill = self.eff_fill_byte_value(term)?;
                for _ in 0..(pad_t.saturating_sub(b.len())) {
                    self.writer.write_bits(fill, 8)?;
                }
            }
        }
        Ok(())
    }

    /// Unparses a string-typed `DfdlValue` encountered in binary representation mode.
    ///
    /// Applies a three-way encoding heuristic for untyped or string-valued binary slots:
    /// 1. Even-length non-empty ASCII hex strings are decoded pair-wise into raw octets.
    /// 2. Strings parseable as `i64` are masked to `requested_bits_opt` (default 32 bits) and
    ///    written as ordered binary integers.
    /// 3. All other strings are emitted byte-for-byte as raw UTF-8/ASCII octets.
    ///
    /// # Arguments
    ///
    /// - `s`: String payload from `DfdlValue::String`.
    /// - `requested_bits_opt`: Optional bit width used only when `s` parses as an `i64`.
    /// - `needs_byte_swap`: Byte-swap flag forwarded to `write_ordered_binary_int` on numeric strings.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all bytes/bits have been written.
    ///
    /// # Errors
    ///
    /// Propagates any `BitWriter` write failure.
    ///
    /// # Encoding Precedence
    ///
    /// Hex-pair decoding takes precedence over decimal integer parsing when the trimmed string
    /// consists solely of an even number of ASCII hex digits (e.g., `"0A1B"` or `"1234"`),
    /// ensuring byte-oriented binary string payloads are never misinterpreted as integers.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    fn unparse_binary_string(
        &mut self,
        s: &str,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        let clean = s.trim();
        // Branch 1: Even-length hex digit string -> decode directly into raw bytes.
        if clean.len().is_multiple_of(2)
            && !clean.is_empty()
            && clean.chars().all(|c| c.is_ascii_hexdigit())
        {
            let b_arr = clean.as_bytes();
            // Step two ASCII hex characters at a time into one 8-bit byte.
            for i in (0..b_arr.len()).step_by(2) {
                if let (Some(&b1), Some(&b2)) = (b_arr.get(i), b_arr.get(i.saturating_add(1))) {
                    if let (Some(h1), Some(h2)) =
                        ((b1 as char).to_digit(16), (b2 as char).to_digit(16))
                    {
                        self.writer.write_bits(((h1 << 4) | h2) as u64, 8)?;
                    }
                }
            }
            Ok(())
        // Branch 2: Decimal integer text -> encode as masked `bits`-wide binary integer.
        } else if let Ok(val_i64) = clean.parse::<i64>() {
            let bits = requested_bits_opt.unwrap_or(32);
            // Build bitmask of `bits` 1-bits (avoiding `1u64 << 64` shift overflow).
            let mask = if bits >= 64 {
                u64::MAX
            } else {
                1u64.checked_shl(bits as u32).unwrap_or(0).saturating_sub(1)
            };
            let raw_u64 = (val_i64 as u64) & mask;
            self.write_ordered_binary_int(raw_u64, bits, needs_byte_swap)
        // Branch 3: Arbitrary text fallback -> write raw bytes verbatim.
        } else {
            // Emit raw un-trimmed `s` bytes so leading/trailing whitespace is preserved.
            for &byte in s.as_bytes() {
                self.writer.write_bits(byte as u64, 8)?;
            }
            Ok(())
        }
    }

    /// Unparses a binary `xs:decimal` or `xs:integer` string into a signed or unsigned
    /// two's-complement bit field, scaling by `dfdl:binaryDecimalVirtualPoint` (`eff_vp`).
    ///
    /// Selects between two encoding paths:
    /// 1. **Arbitrary-precision byte path** (`target_bits > 64`, `lengthKind="prefixed"` without
    ///    explicit bit width, or byte-aligned fields with more than 15 scaled digits): converts
    ///    exact decimal digits to big-endian two's-complement bytes via
    ///    `decimal_digits_to_twos_complement_bytes`, handles non-byte-multiple leading `rem8`
    ///    bits with sign-preservation overflow checks, and emits bytes in `eff_byte_order`.
    /// 2. **Compact `i128`/`u64` path** (`<= 64` bits and `<= 15` digits): parses scaled digits
    ///    into `u128`/`i128`, validates range (including 1-bit signed `{-1, 0, 1}`), masks to
    ///    `target_bits`, and delegates to `write_ordered_binary_int`.
    ///
    /// # Arguments
    ///
    /// - `s`: Canonical decimal string from `DfdlValue::Decimal`.
    /// - `term`: Schema [`SemanticTerm`] owning length and framing properties.
    /// - `requested_bits_opt`: Explicit bit width if resolved (defaults to 32 bits when `None`
    ///   and not `Prefixed`).
    /// - `eff_vp`: Effective `dfdl:binaryDecimalVirtualPoint` scaling exponent.
    /// - `eff_signed`: Whether negative values are permitted (`dfdl:decimalSigned` / XSD type).
    /// - `eff_byte_order`: Resolved `dfdl:byteOrder` for arbitrary-precision byte emission.
    /// - `needs_byte_swap`: Byte-swap flag for `<= 64`-bit MSBF little-endian writes.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the binary two's-complement field is written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for `lengthKind="implicit"` without explicit
    /// length, or `DFDLErrorKind::Unparse` on decimal scaling errors, negative unsigned values,
    /// or bit-width overflow.
    ///
    /// # Precision and Overflow Strategy
    ///
    /// Byte-aligned values longer than 15 decimal digits are routed through the arbitrary-precision
    /// path even when `target_bits <= 64`, avoiding any `u128`/`i128` edge ambiguity around
    /// intermediate scaling. Sub-byte-aligned fields (`rem8 != 0`) validate that all upper
    /// `(8 - rem8)` bits in the most-significant byte match the sign bit (`1` for negative signed,
    /// `0` otherwise) before emitting the `rem8`-bit prefix/suffix.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryDecimalVirtualPoint`, `dfdl:decimalSigned`)
    #[allow(clippy::too_many_arguments)]
    fn unparse_binary_decimal(
        &mut self,
        s: &str,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        eff_vp: i32,
        eff_signed: bool,
        eff_byte_order: ByteOrder,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        // Binary xs:decimal/xs:integer has no fixed implicit width; require explicit or prefixed length.
        if eff_len_kind == LengthKind::Implicit && requested_bits_opt.is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"implicit\" is not supported for binary xs:decimal/xs:integer",
            ));
        }
        // Prefixed fields without a fixed bit width serialize to minimal byte length.
        let is_prefixed_unbounded =
            eff_len_kind == LengthKind::Prefixed && requested_bits_opt.is_none();
        // Default implicit binary decimal width is 32 bits when not overridden.
        let target_bits = requested_bits_opt.unwrap_or(32);
        // Scale decimal string by `eff_vp` without floating-point loss of precision.
        let (is_neg, scaled_digits) = crate::util::scale_decimal_string_exact(s, eff_vp)?;
        // Route > 64-bit, unbounded prefixed, or > 15-digit byte-aligned values through big-int bytes.
        let is_large_or_exact = target_bits > 64
            || is_prefixed_unbounded
            || (target_bits.is_multiple_of(8) && scaled_digits.len() > 15);
        if is_large_or_exact {
            let is_be = eff_byte_order == ByteOrder::BigEndian;
            // Prefixed unbounded decimals emit minimal two's-complement bytes in target byte order.
            if is_prefixed_unbounded {
                let bytes = decimal_digits_to_twos_complement_bytes(
                    is_neg,
                    &scaled_digits,
                    None,
                    eff_signed,
                    is_be,
                )?;
                // Write minimal byte representation verbatim to bitstream.
                for byte in bytes {
                    self.writer.write_bits(byte as u64, 8)?;
                }
                return Ok(());
            }
            // Fixed-width arbitrary-precision path: generate big-endian bytes of `ceil(target_bits / 8)`.
            let num_bytes = target_bits.div_ceil(8);
            let bytes = decimal_digits_to_twos_complement_bytes(
                is_neg,
                &scaled_digits,
                Some(num_bytes),
                eff_signed,
                true,
            )?;
            // Check whether `target_bits` falls on an exact byte boundary or leaves a partial top byte.
            let rem8 = target_bits.checked_rem(8).unwrap_or(0);
            if rem8 == 0 {
                // Byte-aligned width: emit bytes forward for big-endian or reversed for little-endian.
                if is_be {
                    for &byte in &bytes {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                } else {
                    for &byte in bytes.iter().rev() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                }
            } else if let Some((&first, rest)) = bytes.split_first() {
                // Non-byte-multiple width: verify discarded upper `(8 - rem8)` bits preserve sign/zero.
                let mask = 1u8.checked_shl(rem8 as u32).unwrap_or(0).wrapping_sub(1);
                let top_mask = !mask;
                // Highest active bit inside the `rem8`-bit field acts as the two's-complement sign bit.
                let sign_bit = 1u8.checked_shl(rem8.saturating_sub(1) as u32).unwrap_or(0);
                let overflows = if eff_signed {
                    if is_neg {
                        // Negative values must have all discarded bits = 1 and active sign bit = 1.
                        (first & top_mask) != top_mask || (first & sign_bit) == 0
                    } else {
                        // Non-negative signed values must have discarded bits = 0 and active sign bit = 0.
                        (first & top_mask) != 0 || (first & sign_bit) != 0
                    }
                } else {
                    // Unsigned values only require discarded upper bits to be zero.
                    (first & top_mask) != 0
                };
                // Report overflow if any significant magnitude or sign bit would be lost.
                if overflows {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                            s, target_bits
                        ),
                    ));
                }
                // Write the partial `rem8` MSB chunk before full bytes (BE) or after reversed bytes (LE).
                if is_be {
                    // Big-endian: emit the partial top `rem8` bits first, then full trailing octets.
                    self.writer.write_bits((first & mask) as u64, rem8)?;
                    for &byte in rest {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                } else {
                    // Little-endian: emit least-significant full octets first, then the partial `rem8` MSB bits.
                    for &byte in rest.iter().rev() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                    self.writer.write_bits((first & mask) as u64, rem8)?;
                }
            }
            return Ok(());
        }
        // Compact <= 64-bit path: parse scaled magnitude into u128 and apply sign in i128.
        let abs_u128 = scaled_digits.parse::<u128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                    s, target_bits
                ),
            )
        })?;
        // Unsigned binary decimals cannot represent negative non-zero values.
        if !eff_signed && is_neg && abs_u128 > 0 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: Negative value cannot be unparsed as unsigned binary decimal",
            ));
        }
        // Convert unsigned magnitude to signed `i128` (negating when `is_neg` is true).
        let val_i128 = i128::try_from(abs_u128)
            .ok()
            .and_then(|v| if is_neg { v.checked_neg() } else { Some(v) })
            .ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                        s, target_bits
                    ),
                )
            })?;
        // Verify `val_i128` fits within `target_bits` according to signedness.
        let fits = if eff_signed {
            if target_bits == 1 {
                // DFDL §13.7.1 / Daffodil ExplicitTests.tdml (outOfRangeLengthBinaryDecimal5/6):
                // 1-bit signed fields permit 0, 1, or -1 unless 1-bit signed ints are disallowed.
                val_i128 == -1 || val_i128 == 0 || val_i128 == 1
            } else {
                // Standard two's-complement signed range: [-2^(target_bits-1), 2^(target_bits-1) - 1].
                let shift = target_bits.saturating_sub(1);
                let limit = 1i128.checked_shl(shift as u32).unwrap_or(i128::MAX);
                let min = limit.saturating_neg();
                let max = limit.saturating_sub(1);
                val_i128 >= min && val_i128 <= max
            }
        } else {
            // Unsigned binary range: [0, 2^target_bits - 1] (capped at u64::MAX when 64 bits).
            let max = if target_bits >= 64 {
                u64::MAX as i128
            } else {
                (1i128 << target_bits).saturating_sub(1)
            };
            val_i128 >= 0 && val_i128 <= max
        };
        if !fits {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                    s, target_bits
                ),
            ));
        }
        // Mask off sign-extension bits above `target_bits` for sub-64-bit signed values.
        let raw_u64 = if target_bits >= 64 {
            val_i128 as u64
        } else {
            (val_i128 as u64) & ((1u64 << target_bits).wrapping_sub(1))
        };
        self.write_ordered_binary_int(raw_u64, target_bits, needs_byte_swap)
    }

    /// Evaluates a potentially dynamic string-valued calendar property (e.g., `calendarLanguage`
    /// or `calendarTimeZone`) on `term`, returning an owned `String` when set.
    ///
    /// Delegates to `eval_sir_string_prop_opt` so both static schema literals and compiled DFDL
    /// expressions (`{ ... }`) resolve uniformly, then converts any borrowed `Cow` into `String`.
    ///
    /// # Arguments
    ///
    /// - `term`: Schema [`SemanticTerm`] owning the calendar property or dynamic expression.
    /// - `prop_name`: DFDL property name used for dynamic expression lookup.
    /// - `static_val`: Fallback static property string from the compiled calendar plan.
    ///
    /// # Returns
    ///
    /// `Ok(Some(value))` if a static or dynamic value is present, or `Ok(None)` if unset.
    ///
    /// # Errors
    ///
    /// Propagates dynamic DFDL expression evaluation errors from `eval_sir_string_prop_opt`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar properties)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL expressions)
    fn eval_calendar_prop_opt(
        &mut self,
        term: &SemanticTerm,
        prop_name: &'static str,
        static_val: Option<&str>,
    ) -> DFDLResult<Option<alloc::string::String>> {
        self.eval_sir_string_prop_opt(term, prop_name, static_val)
            .map(|o| o.map(alloc::borrow::Cow::into_owned))
    }

    /// Writes `pad_count` leading pad nibbles (`pad_nibble`) followed by `digits` nibbles
    /// (`0..=15` each) to `self.writer`, packing aligned nibble pairs into 8-bit bytes.
    ///
    /// When the total nibble count `(pad_count + digits.len())` is odd, emits the leading
    /// 4-bit nibble first so all remaining nibbles align into full 8-bit byte writes.
    ///
    /// # Arguments
    ///
    /// - `pad_count`: Number of leading high-order pad nibbles to prepend.
    /// - `pad_nibble`: Nibble value (`0x00` for BCD/Packed, `0x0F` for IBM 4690) emitted for each pad slot.
    /// - `digits`: Sequence of nibble values (0..=9 digits and optional trailing packed sign nibble).
    ///
    /// # Returns
    ///
    /// `Ok(())` once all `4 * (pad_count + digits.len())` bits are written.
    ///
    /// # Errors
    ///
    /// Propagates any `BitWriter::write_bits` failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar nibble layout)
    fn write_calendar_nibbles(
        &mut self,
        pad_count: usize,
        pad_nibble: u8,
        digits: &[u8],
    ) -> DFDLResult<()> {
        let total = pad_count.saturating_add(digits.len());
        // Virtual index lookup spanning `[0..pad_count)` pad nibbles and `[pad_count..total)` digits.
        let get_digit = |i: usize| -> u8 {
            if i < pad_count {
                pad_nibble
            } else {
                digits.get(i.saturating_sub(pad_count)).copied().unwrap_or(0)
            }
        };
        let mut idx = 0usize;
        // For odd total nibble counts, write the leading high nibble as 4 bits to byte-align the rest.
        if !total.is_multiple_of(2) {
            self.writer.write_bits(u64::from(get_digit(0) & 0x0F), 4)?;
            idx = 1;
        }
        // Pack consecutive (high, low) nibble pairs into single 8-bit writes (MSN first).
        while idx < total {
            let high = get_digit(idx);
            let low = get_digit(idx.saturating_add(1));
            let byte = (high << 4) | (low & 0x0F);
            self.writer.write_bits(u64::from(byte), 8)?;
            idx = idx.saturating_add(2);
        }
        Ok(())
    }
}

/// Stack-allocated BCD/packed calendar digit buffer avoiding heap `Vec` for common `<= 32`-digit widths.
///
/// Stores numeric nibble values (`0..=15`) inline on the stack up to 32 nibbles (covering all
/// standard `yyyyMMddHHmmssSSS` and packed sign formats), automatically spilling to `Heap`
/// only when `try_from_ascii` or `try_push` exceeds 32 nibbles.
enum CalendarDigits {
    /// Inline fixed-capacity stack buffer used for calendar representations up to 32 nibbles.
    ///
    /// - `buf`: Fixed 32-byte nibble storage; only indices `0..len` are populated (`0..=15` each).
    /// - `len`: Number of active nibbles currently stored in `buf` (`0..=32`).
    Inline { buf: [u8; 32], len: usize },
    /// Heap-allocated fallback buffer used when formatted calendar nibbles exceed 32 entries.
    Heap(Vec<u8>),
}

impl CalendarDigits {
    /// Constructs an inline `CalendarDigits` buffer pre-populated with exactly 6 nibbles
    /// (used by the 6-digit `HHmmss`/`hhmmss` fast-path).
    ///
    /// # Arguments
    ///
    /// - `digits`: Six numeric nibble values (`0..=9`).
    ///
    /// # Returns
    ///
    /// `CalendarDigits::Inline` with `len = 6`.
    fn from_inline6(digits: [u8; 6]) -> Self {
        let mut buf = [0u8; 32];
        // Copy all 6 fast-path nibbles into the front of the 32-byte inline stack array.
        if let Some(dst) = buf.get_mut(..6) {
            dst.copy_from_slice(&digits);
        }
        Self::Inline { buf, len: 6 }
    }

    /// Converts an ASCII digit slice (`'0'..='9'`) into numeric nibble bytes (`0..=9`),
    /// using stack storage for lengths `<= 32` and checked `Vec` allocation beyond that.
    ///
    /// # Arguments
    ///
    /// - `digits`: Verified ASCII decimal digit string.
    ///
    /// # Returns
    ///
    /// `CalendarDigits::Inline` if `digits.len() <= 32`, otherwise `CalendarDigits::Heap`.
    ///
    /// # Errors
    ///
    /// Returns a capacity error from `crate::util::try_push` if heap allocation fails on
    /// unusually long patterns (`> 32` digits).
    fn try_from_ascii(digits: &str) -> DFDLResult<Self> {
        // Keep common <= 32-digit timestamps entirely on the stack.
        if digits.len() <= 32 {
            let mut buf = [0u8; 32];
            // Convert each ASCII digit `'0'..='9'` to numeric nibble `0..=9`.
            for (idx, b) in digits.bytes().enumerate() {
                if let Some(slot) = buf.get_mut(idx) {
                    *slot = b.saturating_sub(b'0');
                }
            }
            return Ok(Self::Inline {
                buf,
                len: digits.len(),
            });
        }
        // Spill to bounded heap vector when calendar pattern exceeds 32 digits.
        let mut out = Vec::with_capacity(digits.len());
        for b in digits.bytes() {
            crate::util::try_push(&mut out, b.saturating_sub(b'0'))?;
        }
        Ok(Self::Heap(out))
    }

    /// Returns a slice view over the populated nibbles in either inline or heap storage.
    ///
    /// # Returns
    ///
    /// Contiguous `&[u8]` slice of nibble values (`0..=15`).
    fn as_slice(&self) -> &[u8] {
        match self {
            // Restrict slice to `0..*len` for inline buffers; `get(..)` avoids panic if invariant breaks.
            Self::Inline { buf, len } => buf.get(..*len).unwrap_or(&[]),
            Self::Heap(v) => v.as_slice(),
        }
    }

    /// Appends a single nibble `b` (typically a packed trailing sign nibble), promoting
    /// `Inline` storage to `Heap` if `len` reaches 32.
    ///
    /// # Arguments
    ///
    /// - `b`: Nibble byte (`0..=15`) to append.
    ///
    /// # Returns
    ///
    /// `Ok(())` on success.
    ///
    /// # Errors
    ///
    /// Returns a memory-limit error from `crate::util::try_push` if heap promotion or push fails.
    fn try_push(&mut self, b: u8) -> DFDLResult<()> {
        match self {
            Self::Inline { buf, len } => {
                // Append in place while inline capacity remains.
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = b;
                    *len = len.saturating_add(1);
                    return Ok(());
                }
                // Inline buffer is full (32 nibbles): migrate contents to heap Vec before pushing `b`.
                let mut v = Vec::with_capacity(64);
                for &sb in buf.iter() {
                    crate::util::try_push(&mut v, sb)?;
                }
                crate::util::try_push(&mut v, b)?;
                *self = Self::Heap(v);
                Ok(())
            }
            // Already heap-backed: push directly with checked capacity guard.
            Self::Heap(v) => crate::util::try_push(v, b),
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Formats a calendar `DfdlValue` into BCD/packed numeric digits according to `term`'s
    /// `dfdl:calendarPattern`, `calendarLanguage`, and `calendarTimeZone`.
    ///
    /// Validates explicit pattern syntax against `binaryCalendarRep`, resolves implicit ICU
    /// patterns (`yyyyMMdd`, `HHmmss`, `yyyyMMddHHmmss`), uses a zero-allocation 6-digit
    /// fast-path for standard `HHmmss`/`hhmmss` times, and ensures the formatted output contains
    /// only ASCII decimal digits.
    ///
    /// # Arguments
    ///
    /// - `val`: Calendar `DfdlValue` (`Date`, `Time`, or `DateTime`) used to select implicit
    ///   patterns and simple-type validation rules.
    /// - `s_val`: Canonical ISO-8601 calendar string representation of `val`.
    /// - `term`: Schema [`SemanticTerm`] owning the `CalendarPlan` and dynamic properties.
    ///
    /// # Returns
    ///
    /// [`CalendarDigits`] containing one `0..=9` byte per formatted digit.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for missing explicit patterns or invalid
    /// binary calendar pattern tokens/language, or `DFDLErrorKind::Unparse` if calendar
    /// formatting fails or yields non-digit characters.
    ///
    /// # 6-Digit Time Fast-Path
    ///
    /// Unzoned `"HH:MM:SS"` values (excluding `"24:..."` midnight rollover) formatted under
    /// `"HHmmss"` or `"hhmmss"` with empty/`"UTC"` timezone bypass general calendar formatting
    /// and populate a 6-nibble stack buffer directly.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (`dfdl:calendarPattern`, `dfdl:calendarLanguage`, `dfdl:calendarTimeZone`)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar digit patterns)
    fn collect_binary_calendar_digits(
        &mut self,
        val: &DfdlValue,
        s_val: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<CalendarDigits> {
        let cal_opt = term.calendar_plan(self.schema);
        let pat_raw = cal_opt.and_then(|c| c.pattern_raw.as_deref());
        // Require a non-empty `calendarPattern` when `calendarPatternKind="explicit"`.
        if cal_opt.is_some_and(|c| c.pattern_kind_explicit) && pat_raw.is_none_or(str::is_empty) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        let cal_rep = cal_opt.map(|c| c.binary_rep).unwrap_or_default();
        // Validate pattern tokens for packed/BCD/IBM4690 calendar representations (digits-only tokens).
        if let Some(p) = pat_raw {
            if !p.is_empty()
                && matches!(
                    cal_rep,
                    BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed
                )
            {
                // Validate binary pattern tokens (packed/BCD calendars disallow literal/alphabetic tokens).
                let rep_name = match cal_rep {
                    BinaryCalendarRep::Packed => "packed",
                    BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                    _ => "bcd",
                };
                // Determine target XSD calendar simple type for pattern token validation.
                let cal_st = match val {
                    DfdlValue::Date(_) => crate::infoset::DfdlSimpleType::Date,
                    DfdlValue::Time(_) => crate::infoset::DfdlSimpleType::Time,
                    _ => crate::infoset::DfdlSimpleType::DateTime,
                };
                // Reuse the compile-time CompiledCalendarPattern when present to avoid
                // re-parsing the pattern through Pest on every binary calendar field.
                if let Some(compiled) = cal_opt
                    .and_then(|c| c.compiled_pattern.as_ref())
                    .filter(|c| c.raw == p)
                {
                    compiled.validate_binary_tokens(cal_st, rep_name)?;
                    compiled.validate_for_type(cal_st)?;
                } else {
                    // Fallback: parse and validate the pattern string dynamically.
                    crate::expr::properties::validate_binary_calendar_pattern(p, cal_st, rep_name)?;
                }
            }
        }
        // Select DFDL §13.11 implicit patterns when no explicit pattern string is provided.
        let implicit_pat = match val {
            DfdlValue::Date(_) => "yyyyMMdd",
            DfdlValue::Time(_) => "HHmmss",
            _ => "yyyyMMddHHmmss",
        };
        // Prefer explicit non-empty `pattern_raw` over the type-specific implicit pattern.
        let pat = match pat_raw {
            Some(p) if !p.is_empty() => p,
            _ => implicit_pat,
        };
        // Resolve and validate `dfdl:calendarLanguage` (skipping validation for default "en").
        let lang_ref = self.eval_calendar_prop_opt(
            term,
            "calendarLanguage",
            cal_opt.and_then(|c| c.language.as_deref()),
        )?;
        if let Some(ref lang) = lang_ref {
            // Non-English language tags must conform to BCP-47/DFDL calendarLanguage syntax.
            if lang != "en" {
                crate::kernel::shared::calendar::validate_calendar_language_syntax(lang)?;
            }
        }
        // Resolve optional `dfdl:calendarTimeZone` (static or dynamic DFDL expression).
        let tz_ref = self.eval_calendar_prop_opt(
            term,
            "calendarTimeZone",
            cal_opt.and_then(|c| c.time_zone_raw.as_deref()),
        )?;
        // Fast-path: When effective pattern is standard "HHmmss" or "hhmmss" with no non-UTC timezone override,
        // extract the 6 digits of unzoned "HH:MM:SS" directly into stack storage without heap allocation.
        let s_trimmed = s_val.trim();
        if matches!(pat, "HHmmss" | "hhmmss")
            && tz_ref.as_deref().is_none_or(|t| t.is_empty() || t == "UTC")
            && !s_trimmed.starts_with("24:")
        {
            // Match exact 8-byte "HH:MM:SS" layout (no fractional seconds or zone suffix).
            if let [h1, h2, b':', m1, m2, b':', s1, s2] = *s_trimmed.as_bytes() {
                let digits = [h1, h2, m1, m2, s1, s2];
                // Reject non-digit characters early before arithmetic.
                if !digits.iter().all(u8::is_ascii_digit) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Invalid calendar value '{}'", s_val),
                    ));
                }
                // Decode two-digit hour, minute, and second components.
                let hh = h1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(h2.saturating_sub(b'0'));
                let mm = m1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(m2.saturating_sub(b'0'));
                let ss = s1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(s2.saturating_sub(b'0'));
                // Enforce valid ISO wall-clock component bounds (00..23, 00..59, 00..59).
                if hh >= 24 || mm >= 60 || ss >= 60 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Invalid calendar value '{}'", s_val),
                    ));
                }
                // Map 24-hour `hh` to 12-hour `1..=12` when pattern uses lowercase `hhmmss`.
                let (d0, d1) = if pat == "hhmmss" {
                    let h12 = match hh.checked_rem(12) {
                        Some(0) | None => 12u8,
                        Some(v) => v,
                    };
                    (h12 / 10, h12 % 10)
                } else {
                    (h1.saturating_sub(b'0'), h2.saturating_sub(b'0'))
                };
                // Return stack-allocated 6-nibble buffer without any heap allocation.
                return Ok(CalendarDigits::from_inline6([
                    d0,
                    d1,
                    m1.saturating_sub(b'0'),
                    m2.saturating_sub(b'0'),
                    s1.saturating_sub(b'0'),
                    s2.saturating_sub(b'0'),
                ]));
            }
        }
        // General calendar formatting path using precompiled pattern AST when available.
        let compiled_pat = pat_raw
            .filter(|p| !p.is_empty())
            .and_then(|_| cal_opt.and_then(|c| c.compiled_pattern.as_ref()));
        let formatted = crate::kernel::shared::calendar::format_calendar_with_compiled_opts(
            s_val,
            pat,
            compiled_pat,
            lang_ref.as_deref(),
            tz_ref.as_deref(),
            cal_opt.map(|c| c.first_day_of_week).unwrap_or_default(),
            cal_opt.map_or(1, |c| c.days_in_first_week),
            cal_opt.is_none_or(|c| c.observe_dst),
        )?;
        // Binary nibble calendars cannot encode separators, letters, or empty outputs.
        if formatted.is_empty() || !formatted.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Binary calendar formatted value '{}' contains non-digit characters",
                    formatted
                ),
            ));
        }
        CalendarDigits::try_from_ascii(&formatted)
    }

    /// Unparses a binary calendar value (`xs:dateTime`, `xs:date`, or `xs:time`) according to
    /// `dfdl:binaryCalendarRep`.
    ///
    /// Supports five binary calendar encodings:
    /// - `bcd` and `ibm4690Packed`: formats digits via `collect_binary_calendar_digits` and pads
    ///   leading nibbles with `0x00` (BCD) or `0x0F` (IBM 4690).
    /// - `packed`: formats digits, appends a positive or zero packed sign nibble (default `0x0C`
    ///   or custom `dfdl:binaryPackedSignCodes`), trims redundant leading zero nibbles when
    ///   fitting an explicit or even-byte boundary, and pads leading nibbles with `0x00`.
    /// - `binarySeconds` and `binaryMilliseconds` (`xs:dateTime` only): computes signed 32-bit
    ///   seconds or 64-bit milliseconds relative to `dfdl:binaryCalendarEpoch` (default
    ///   `1970-01-01T00:00:00+00:00`), honoring timezone offsets and `dfdl:byteOrder`.
    ///
    /// # Arguments
    ///
    /// - `val`: Calendar `DfdlValue` (`DateTime`, `Date`, or `Time`).
    /// - `s_val`: Canonical ISO-8601 string rendering of `val` (e.g. from `IsoStackBuf`).
    /// - `term`: Schema [`SemanticTerm`] supplying calendar, framing, and byte-order properties.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the encoded binary calendar bytes or nibbles have been emitted.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for illegal `lengthKind` / `lengthUnits` /
    /// `calendarPatternKind` combinations or invalid `binaryCalendarEpoch`, and `DFDLErrorKind::Unparse`
    /// for explicit length overflows, invalid runtime calendar values, or 32-bit `binarySeconds`
    /// overflow.
    ///
    /// # Packed Calendar Trimming & Padding
    ///
    /// When `binaryCalendarRep="packed"` produces a leading `'0'` digit nibble solely because
    /// the formatted digit count + trailing sign nibble is one nibble wider than an explicit
    /// nibble count or an even-byte boundary, that redundant leading `'0'` is stripped before
    /// computing `pad_count`.
    ///
    /// # Epoch Timestamp Normalization
    ///
    /// For `binarySeconds` / `binaryMilliseconds`, when `binaryCalendarEpoch` and the runtime
    /// `xs:dateTime` value carry identical timezone tokens (including both unzoned), their
    /// wall-clock timestamps are subtracted directly; otherwise both are shifted to UTC
    /// milliseconds via `offset_minutes * 60_000`.
    ///
    /// # Representation Quick Reference
    ///
    /// - `Bcd`: 4-bit digits only, `0x00` left-padding, minimum 4 bits (explicit) or byte-aligned.
    /// - `Ibm4690Packed`: 4-bit digits only, `0x0F` left-padding, minimum 4 bits.
    /// - `Packed`: 4-bit digits + trailing sign nibble (`p_nib`/`z_nib`), `0x00` left-padding,
    ///   minimum 8 bits when explicit length is in bits.
    /// - `BinarySeconds`: 32-bit signed integer seconds since `binaryCalendarEpoch`.
    /// - `BinaryMilliseconds`: 64-bit signed integer milliseconds since `binaryCalendarEpoch`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar representation)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 formats)
    pub(crate) fn unparse_binary_calendar_val(
        &mut self,
        val: &DfdlValue,
        s_val: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        // Binary calendar fields cannot use character length units.
        if term.framing.length_units == LengthUnits::Characters
            && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Prefixed)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed for binary calendar",
            ));
        }
        let cal_opt = term.calendar_plan(self.schema);
        let cal_rep = cal_opt.map(|c| c.binary_rep).unwrap_or_default();
        let explicit_len_opt = self.resolve_explicit_length(term)?;
        // Classify length-expression or prefixed errors as runtime Unparse Errors.
        let runtime_or_prefixed_len = eff_len_kind == LengthKind::Prefixed
            || self.schema.term_expr_ast(term.id, ExprOrigin::Length).is_some();
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Unparse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        let rt_len_prefix = if runtime_or_prefixed_len {
            "Unparse Error"
        } else {
            "Schema Definition Error"
        };
        // lengthKind="pattern" is disallowed for binary calendar representations.
        if eff_len_kind == LengthKind::Pattern {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"pattern\" is not allowed for binary calendar",
            ));
        }
        // Packed/BCD calendars require explicit calendarPatternKind and non-implicit length.
        if matches!(
            cal_rep,
            BinaryCalendarRep::Packed | BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed
        ) {
            // Implicit calendar patterns are only allowed for text/binarySeconds/binaryMilliseconds.
            if !cal_opt.is_some_and(|c| c.pattern_kind_explicit) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: calendarPatternKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
            // Reject lengthKind="implicit" when no explicit length could be resolved.
            if eff_len_kind == LengthKind::Implicit && explicit_len_opt.is_none() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
        }
        // Convert explicit length (bits or bytes) into an exact nibble count for packed/BCD calendars.
        let requested_nibbles = if let Some(len) = explicit_len_opt {
            if matches!(
                cal_rep,
                BinaryCalendarRep::Packed
                    | BinaryCalendarRep::Bcd
                    | BinaryCalendarRep::Ibm4690Packed
            ) {
                // Zero-length packed/BCD calendar fields cannot hold even a single digit or sign nibble.
                if len == 0 {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "{}: packed/BCD calendar explicit length must be non-zero",
                            rt_len_prefix
                        ),
                    ));
                }
                // Convert explicit length in bytes to 2 nibbles per byte.
                match term.framing.length_units {
                    LengthUnits::Bits => {
                        // Packed binary calendar requires at least one digit nibble + one sign nibble (8 bits).
                        if cal_rep == BinaryCalendarRep::Packed && len < 8 {
                            return Err(DFDLError::new(
                                rt_len_err_kind,
                                &alloc::format!(
                                    "{}: Packed binary calendar length ({} bits) must be at least 8 bits",
                                    rt_len_prefix, len
                                ),
                            ));
                        }
                        // All nibble-packed representations require bit lengths divisible by 4.
                        if !len.is_multiple_of(4) {
                            return Err(DFDLError::new(
                                rt_len_err_kind,
                                &alloc::format!(
                                    "{}: The given length ({} bits) must be a multiple of 4 when using packed binary formats",
                                    rt_len_prefix, len
                                ),
                            ));
                        }
                        Some(len / 4)
                    }
                    // Byte length units (characters already rejected above) yield `len * 2` nibbles.
                    _ => Some(len.saturating_mul(2)),
                }
            } else {
                None
            }
        } else {
            None
        };

        match cal_rep {
            BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed => {
                // Collect formatted decimal digits and pad left with 0x00 (BCD) or 0x0F (IBM 4690).
                let digits_buf = self.collect_binary_calendar_digits(val, s_val, term)?;
                let digits = digits_buf.as_slice();
                let is_ibm4690 = cal_rep == BinaryCalendarRep::Ibm4690Packed;
                let pad_nibble: u8 = if is_ibm4690 { 0x0F } else { 0x00 };
                // Check explicit nibble capacity and calculate required left-padding nibbles.
                let pad_count = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() > req_nibs {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Binary calendar digit count ({}) exceeds explicit length ({} nibbles)",
                                digits.len(),
                                req_nibs
                            ),
                        ));
                    }
                    req_nibs.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    // Byte-align odd digit counts when no explicit nibble width is specified.
                    1
                } else {
                    0
                };
                self.write_calendar_nibbles(pad_count, pad_nibble, digits)
            }
            BinaryCalendarRep::Packed => {
                // Resolve packed sign nibbles; calendar dates/times are non-negative (positive or zero).
                let sign_codes = term
                    .binary_format(self.schema)
                    .and_then(|b| b.binary_packed_sign_codes.as_deref());
                // Extract (positive, negative, unsigned, zero) sign nibbles; default to IBM C/D/F/C.
                let (p_nib, _n_nib, _u_nib, z_nib) =
                    crate::util::parse_packed_sign_codes(sign_codes)?
                        .unwrap_or((0x0C, 0x0D, 0x0F, 0x0C));
                let mut raw_digits = self.collect_binary_calendar_digits(val, s_val, term)?;
                // Choose zero sign nibble when all digits are '0', otherwise positive sign nibble.
                let sign_nibble = if raw_digits.as_slice().iter().all(|&d| d == 0) {
                    z_nib
                } else {
                    p_nib
                };
                raw_digits.try_push(sign_nibble)?;
                let digits: &[u8] = raw_digits.as_slice();
                // Trim a single redundant leading 0 digit nibble when it makes `digits` fit an
                // explicit nibble length or byte-aligns an odd-nibble implicit/prefixed sequence.
                let digits = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() == req_nibs.saturating_add(1) && digits.first() == Some(&0) {
                        digits.get(1..).unwrap_or(digits)
                    } else {
                        digits
                    }
                } else if digits.len() > 2
                    && digits.first() == Some(&0)
                    && !digits.len().is_multiple_of(2)
                {
                    digits.get(1..).unwrap_or(digits)
                } else {
                    digits
                };
                // Validate packed nibble count against explicit width and left-pad with 0x00 nibbles.
                let pad_count = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() > req_nibs {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Packed calendar nibble count ({}) exceeds explicit length ({} nibbles)",
                                digits.len(),
                                req_nibs
                            ),
                        ));
                    }
                    req_nibs.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    // Pad odd implicit packed nibble count to whole bytes.
                    1
                } else {
                    0
                };
                self.write_calendar_nibbles(pad_count, 0x00, digits)
            }
            BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds => {
                let is_sec = cal_rep == BinaryCalendarRep::BinarySeconds;
                // DFDL §13.11.2 restricts binarySeconds/binaryMilliseconds strictly to xs:dateTime.
                if !matches!(val, DfdlValue::DateTime(_)) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: {:?} is only allowed for xs:dateTime",
                            cal_rep
                        ),
                    ));
                }
                // Epoch-based representations do not support delimited, endOfParent, or pattern lengths.
                if matches!(
                    eff_len_kind,
                    LengthKind::Delimited | LengthKind::EndOfParent | LengthKind::Pattern
                ) {
                    let lk_name = match eff_len_kind {
                        LengthKind::Delimited => "delimited",
                        LengthKind::EndOfParent => "endOfParent",
                        _ => "pattern",
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: lengthKind=\"{}\" is not allowed with binarySeconds/binaryMilliseconds",
                            lk_name
                        ),
                    ));
                }
                // binarySeconds is always 32 bits (4 bytes); binaryMilliseconds is always 64 bits (8 bytes).
                let expected_bits = if is_sec { 32usize } else { 64usize };
                // Validate explicit/prefixed bit length matches fixed 32-bit or 64-bit representation size.
                if let Some(len) = explicit_len_opt {
                    let bits = match term.framing.length_units {
                        LengthUnits::Bits => len,
                        _ => len.saturating_mul(8),
                    };
                    if bits != expected_bits {
                        return Err(DFDLError::new(
                            rt_len_err_kind,
                            &alloc::format!(
                                "{}: {:?} requires exact length of {} bits, got {} bits",
                                rt_len_prefix, cal_rep, expected_bits, bits
                            ),
                        ));
                    }
                }
                let byte_len = if is_sec { 4usize } else { 8usize };
                // Parse schema `binaryCalendarEpoch` (defaults to Unix epoch 1970-01-01T00:00:00+00:00).
                let epoch_str = cal_opt
                    .and_then(|c| c.binary_epoch.as_deref())
                    .unwrap_or("1970-01-01T00:00:00+00:00");
                let (epoch_wall_ms, epoch_tz) =
                    crate::kernel::shared::calendar::parse_xs_date_time_wall_ms(epoch_str)
                        .map_err(|e| DFDLError::new(DFDLErrorKind::SchemaDefinition, e.message.as_str()))?;
                // Convert optional epoch timezone suffix to signed minutes east of UTC.
                let epoch_off = if epoch_tz.is_empty() {
                    0
                } else {
                    crate::kernel::shared::calendar::parse_tz_offset_minutes(epoch_tz).ok_or_else(
                        || {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                                    epoch_tz
                                ),
                            )
                        },
                    )?
                };
                // Parse runtime xs:dateTime wall-clock milliseconds and optional timezone offset.
                let (val_wall_ms, val_tz) =
                    crate::kernel::shared::calendar::parse_xs_date_time_wall_ms(s_val.trim())
                        .map_err(|e| DFDLError::new(DFDLErrorKind::Unparse, e.message.as_str()))?;
                // Convert optional runtime timezone suffix to signed minutes east of UTC.
                let val_off = if val_tz.is_empty() {
                    0
                } else {
                    crate::kernel::shared::calendar::parse_tz_offset_minutes(val_tz).ok_or_else(
                        || {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Invalid timezone '{}' in binary calendar value",
                                    val_tz
                                ),
                            )
                        },
                    )?
                };
                // When epoch and value share the exact same timezone token (including both unzoned),
                // compare wall-clock times directly; otherwise normalize both to UTC milliseconds.
                let epoch_utc_ms = if epoch_tz == val_tz {
                    epoch_wall_ms
                } else {
                    // Subtract `offset_minutes * 60_000` to shift local wall time back to UTC.
                    epoch_wall_ms
                        .checked_sub(i64::from(epoch_off).saturating_mul(60_000))
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: binary calendar epoch timestamp overflow",
                            )
                        })?
                };
                let val_utc_ms = if epoch_tz == val_tz {
                    val_wall_ms
                } else {
                    // Shift runtime wall-clock timestamp back to UTC milliseconds.
                    val_wall_ms
                        .checked_sub(i64::from(val_off).saturating_mul(60_000))
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: binary calendar timestamp overflow",
                            )
                        })?
                };
                // Subtract epoch UTC ms from value UTC ms with overflow protection.
                let diff_ms = val_utc_ms.checked_sub(epoch_utc_ms).ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: binary calendar difference exceeds 64-bit range",
                    )
                })?;
                // Convert millisecond delta to floor-divided seconds for 32-bit `binarySeconds`.
                let raw_val = if is_sec {
                    let secs = diff_ms.div_euclid(1000);
                    if i32::try_from(secs).is_err() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: binarySeconds value {} overflows signed 32-bit integer range",
                                secs
                            ),
                        ));
                    }
                    secs
                } else {
                    diff_ms
                };
                // Serialize 4-byte or 8-byte signed integer in the element's effective byte order.
                let eff_bo = self.eff_byte_order(term);
                let is_be = eff_bo == ByteOrder::BigEndian;
                let mut stack_buf = [0u8; 8];
                let out_len = byte_len.min(8);
                if is_be {
                    // Big-endian: take the low `out_len` bytes from the end of `to_be_bytes()`.
                    let bytes = raw_val.to_be_bytes();
                    let src_start = 8usize.saturating_sub(out_len);
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(src_start..))
                    {
                        dst.copy_from_slice(src);
                    }
                } else {
                    // Little-endian: take the first `out_len` bytes from `to_le_bytes()`.
                    let bytes = raw_val.to_le_bytes();
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(..out_len))
                    {
                        dst.copy_from_slice(src);
                    }
                }
                // Use bulk `write_bytes` fast-path when writer is byte-aligned; otherwise emit bit-by-bit.
                if let Some(slice) = stack_buf.get(..out_len) {
                    if self.writer.is_byte_aligned() {
                        self.writer.write_bytes(slice)?;
                    } else {
                        for &byte in slice {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Writes packed/BCD bytes with exact 4-bit nibble or 8-bit byte framing and overflow validation.
    ///
    /// Supports both unbounded writes (`requested_bits_opt == None`, writing `bytes` verbatim)
    /// and explicit bit-width writes (enforcing `bits >= min_bits` and `bits % 4 == 0`).
    /// For byte-aligned explicit widths (`bits % 8 == 0`), prepends `pad_byte` octets; for
    /// odd-nibble widths (`bits % 8 == 4`), strips any synthetic leading `high_pad_nibble`
    /// produced by byte-aligned encoders (`encode_packed_decimal_with_signs`,
    /// `encode_ibm4690_packed_digits`, `encode_bcd_digits`), verifies active nibble count fits
    /// `bits / 4`, writes leading `high_pad_nibble` padding, and emits the active nibbles.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Byte-aligned encoded packed/BCD/IBM4690 byte slice.
    /// - `requested_bits_opt`: Explicit or prefixed length in bits, or `None` for unpadded write.
    /// - `min_bits`: Minimum valid bit width (`8` for IBM packed decimal, `4` for BCD/IBM4690).
    /// - `pad_byte`: Full-byte pad value (`0x00` for Packed/BCD, `0xFF` for IBM 4690).
    /// - `high_pad_nibble`: Leading 4-bit filler nibble (`0x00` for Packed/BCD, `0x0F` for IBM 4690).
    /// - `rep_label`: Human-readable representation name used in diagnostics.
    /// - `len_err_kind`: Error kind (`SchemaDefinition` or `Unparse`) for invalid `bits` constraints.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all padded nibbles/bytes are written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `len_err_kind` if `bits < min_bits` or `bits` is not a multiple of 4, or
    /// `DFDLErrorKind::Unparse` if the encoded byte or nibble length exceeds `bits`.
    ///
    /// # Odd-Nibble Padding & Synthetic Nibble Stripping
    ///
    /// Byte-oriented encoders (`encode_packed_decimal_with_signs`, `encode_ibm4690_packed_digits`,
    /// `encode_bcd_digits`) always return full bytes by prepending `high_pad_nibble` (`0x00` or
    /// `0x0F`) when the natural nibble count is odd. When `requested_bits_opt` specifies an odd
    /// nibble width (`8k + 4` bits), this helper detects that synthetic leading nibble via
    /// `has_synth_pad`, subtracts it from `active_nibbles`, left-pads to `target_nibbles`, and
    /// writes the remaining nibbles without an extra pad nibble.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 nibble framing)
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_nibble_packed_bytes(
        &mut self,
        bytes: &[u8],
        requested_bits_opt: Option<usize>,
        min_bits: usize,
        pad_byte: u8,
        high_pad_nibble: u8,
        rep_label: &str,
        len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<()> {
        // Without an explicit bit length, emit the minimal encoded bytes directly.
        let Some(bits) = requested_bits_opt else {
            return self.writer.write_bytes(bytes);
        };
        // Packed/BCD formats require nibble-multiple bit lengths >= representation minimum.
        if bits < min_bits || !bits.is_multiple_of(4) {
            let err_prefix = if len_err_kind == DFDLErrorKind::Unparse {
                "Unparse Error"
            } else {
                "Schema Definition Error"
            };
            return Err(DFDLError::new(
                len_err_kind,
                &alloc::format!(
                    "{}: Length {} bits invalid for {} (minimum {} bits, multiple of 4)",
                    err_prefix, bits, rep_label, min_bits
                ),
            ));
        }
        let rem8 = bits.checked_rem(8).unwrap_or(0);
        // Byte-aligned width (8k bits): check byte overflow and left-pad with `pad_byte`.
        if rem8 == 0 {
            let target_bytes = bits.checked_div(8).unwrap_or(0);
            // Reject encoded representations wider than the explicit byte width.
            if bytes.len() > target_bytes {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: {} byte length ({}) exceeds explicit length ({} bytes)",
                        rep_label, bytes.len(), target_bytes
                    ),
                ));
            }
            // Left-pad leading bytes (`0x00` for Packed/BCD, `0xFF` for IBM 4690).
            let pad = target_bytes.saturating_sub(bytes.len());
            for _ in 0..pad {
                self.writer.write_bits(u64::from(pad_byte), 8)?;
            }
            // Emit encoded payload octets.
            for &b in bytes {
                self.writer.write_bits(u64::from(b), 8)?;
            }
            return Ok(());
        }

        // Odd nibble width (8k + 4 bits): compute exact active nibble slice skipping any synthetic high pad nibble.
        let target_nibbles = bits.checked_div(4).unwrap_or(0);
        let first_hi = bytes.first().copied().unwrap_or(0) >> 4;
        // Detect if byte[0]'s high nibble is a byte-alignment pad added by the encoder.
        let has_synth_pad = !bytes.is_empty() && first_hi == (high_pad_nibble & 0x0F);
        let active_nibbles = bytes
            .len()
            .saturating_mul(2)
            .saturating_sub(usize::from(has_synth_pad));
        // Reject if active digits (+ optional sign nibble) exceed `target_nibbles`.
        if active_nibbles > target_nibbles {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: {} nibble length ({}) exceeds explicit length ({} bits)",
                    rep_label, active_nibbles, bits
                ),
            ));
        }
        // Emit missing leading pad nibbles before writing the active nibbles.
        let pad_nibbles = target_nibbles.saturating_sub(active_nibbles);
        for _ in 0..pad_nibbles {
            self.writer.write_bits(u64::from(high_pad_nibble & 0x0F), 4)?;
        }
        if has_synth_pad {
            // Drop the encoder's synthetic leading pad nibble and write the low nibble of byte[0] as 4 bits.
            if let Some((&first, rest)) = bytes.split_first() {
                self.writer.write_bits(u64::from(first & 0x0F), 4)?;
                for &b in rest {
                    self.writer.write_bits(u64::from(b), 8)?;
                }
            }
        } else {
            // No synthetic pad nibble present; emit all encoded bytes directly.
            for &b in bytes {
                self.writer.write_bits(u64::from(b), 8)?;
            }
        }
        Ok(())
    }
}

/// Extracts `(is_negative, scaled_digits)` for Packed, IBM4690, and BCD unparsing without `f64`.
///
/// Integer `DfdlValue` variants format their exact unsigned magnitude via `unsigned_abs()`
/// (ignoring `virtual_point` because integers have no fractional digits), whereas `Decimal`
/// and `String` variants invoke `crate::util::scale_decimal_string_exact` to shift the
/// decimal point by `virtual_point` cleanly in base-10.
///
/// # Arguments
///
/// - `val`: Numeric, decimal, or string `DfdlValue` to decompose.
/// - `virtual_point`: Effective `dfdl:binaryDecimalVirtualPoint` applied to `Decimal`/`String`.
/// - `rep_label`: Representation name included in unsupported-type error messages.
///
/// # Returns
///
/// Tuple `(is_negative, ascii_digits)` with unsigned ASCII decimal digits and sign flag.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if `val` is a non-numeric type (e.g., `Float`, `Boolean`,
/// `HexBinary`, or calendar) or if `scale_decimal_string_exact` rejects invalid decimal text.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryDecimalVirtualPoint`)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
fn val_to_scaled_decimal_parts(
    val: &DfdlValue,
    virtual_point: i32,
    rep_label: &str,
) -> DFDLResult<(bool, alloc::string::String)> {
    match val {
        // Signed integer primitives convert via `unsigned_abs()` to avoid `MIN` negation overflow.
        DfdlValue::Int(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Long(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Short(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Byte(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        // Unsigned integer primitives are always non-negative (`is_neg = false`).
        DfdlValue::UnsignedInt(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedLong(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedShort(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedByte(v) => Ok((false, alloc::format!("{}", v))),
        // Decimal/string inputs perform exact string-based scaling by `virtual_point`.
        DfdlValue::Decimal(s) | DfdlValue::String(s) => {
            crate::util::scale_decimal_string_exact(s, virtual_point)
        }
        // Non-numeric values cannot be encoded as packed/BCD decimal digits.
        _ => Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Cannot unparse {:?} as {}", val, rep_label),
        )),
    }
}

/// Converts scaled integer digits `(is_neg, digits)` into two's-complement bytes, checking overflow.
///
/// Performs exact base-10 to base-256 conversion by repeated division by 256 so arbitrary-width
/// `xs:decimal` and `xs:integer` elements (> 64 bits) never lose precision. Handles:
/// - Twos-complement negation (inserting a `0x00` headroom byte before bitwise-NOT + 1 when the
///   magnitude's MSB is set and is not an exact power of two `0x80 0x00..`).
/// - Positive sign-bit disambiguation (prepending `0x00` when `signed == true` and MSB is set).
/// - Fixed-length sign/zero extension or leading-byte truncation with overflow verification
///   when `num_bytes` is `Some(target_len)`.
/// - Byte-order reversal when `is_be` is `false`.
///
/// # Arguments
///
/// - `is_neg`: `true` if the value is negative (`digits == "0"` is treated as non-negative).
/// - `digits`: Unsigned ASCII decimal digit string (already scaled by virtual decimal point).
/// - `num_bytes`: Optional fixed output byte width (`Some(n)`) or `None` for minimal length
///   (used for unbounded `lengthKind="prefixed"` decimals).
/// - `signed`: Whether the binary representation is signed (`dfdl:decimalSigned`).
/// - `is_be`: `true` for big-endian byte order, `false` for little-endian.
///
/// # Returns
///
/// `Vec<u8>` containing the two's-complement (or unsigned) binary representation in `is_be` order.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if a negative non-zero value is passed with `signed == false`,
/// or if the encoded byte sequence overflows `num_bytes`.
///
    /// # Base-256 Long Division & Sign Extension
    ///
    /// Base-10 digits are iteratively divided by `256` (`cur = rem * 10 + d`) to extract
    /// little-endian base-256 bytes without intermediate integer width limits. After reversing
    /// to big-endian, negative magnitudes are two's-complemented, positive signed values with
    /// bit 7 set gain a leading `0x00`, and fixed-length truncation validates that all discarded
    /// upper bytes are redundant sign/zero extensions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Arbitrary-precision two's-complement binary decimals)
    pub(crate) fn decimal_digits_to_twos_complement_bytes(
    is_neg: bool,
    digits: &str,
    num_bytes: Option<usize>,
    signed: bool,
    is_be: bool,
) -> DFDLResult<Vec<u8>> {
    // Reject negative non-zero magnitudes when `dfdl:decimalSigned="no"`.
    if !signed && is_neg && digits != "0" {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Negative xs:decimal cannot be unparsed when decimalSigned='no'",
        ));
    }
    // Convert ASCII digits to numeric 0..=9 array for base-256 long division.
    let mut scaled_digits = Vec::<u8>::with_capacity(digits.len());
    for b in digits.bytes() {
        scaled_digits.push(b.saturating_sub(b'0'));
    }

    // Repeatedly divide decimal digit array by 256 to collect little-endian base-256 bytes.
    let mut le_bytes = Vec::<u8>::new();
    let mut work = scaled_digits;
    while work.iter().any(|&d| d != 0) {
        let mut rem: u16 = 0;
        let mut next = Vec::with_capacity(work.len());
        let mut started = false;
        // Single long-division pass over `work`: quotient goes to `next`, remainder becomes next LE byte.
        for d in work {
            let cur = rem.saturating_mul(10).saturating_add(u16::from(d));
            let q = (cur / 256) as u8;
            rem = cur % 256;
            // Suppress leading zero digits in the quotient.
            if q != 0 || started {
                started = true;
                next.push(q);
            }
        }
        le_bytes.push(rem as u8);
        work = next;
    }
    // Zero magnitude produces a single 0x00 byte.
    if le_bytes.is_empty() {
        le_bytes.push(0);
    }

    // Convert collected magnitude bytes to big-endian order for sign adjustment and sizing.
    let mut be_bytes = le_bytes;
    be_bytes.reverse();

    if is_neg && be_bytes.iter().any(|&b| b != 0) {
        // Ensure headroom before two's-complement negation unless magnitude is exact -2^(8k-1).
        if (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0 {
            // Exact `0x80 0x00 ...` negates cleanly to `0x80 0x00 ...` in the same byte count.
            let is_min_pow2 = be_bytes.first().copied() == Some(0x80)
                && be_bytes.iter().skip(1).all(|&b| b == 0);
            if !is_min_pow2 {
                be_bytes.insert(0, 0);
            }
        }
        // Invert all bits (one's complement).
        for b in &mut be_bytes {
            *b = !*b;
        }
        // Add 1 from least-significant byte to complete two's complement.
        let mut carry = 1u16;
        for b in be_bytes.iter_mut().rev() {
            let sum = u16::from(*b).saturating_add(carry);
            *b = sum as u8;
            carry = sum >> 8;
        }
    } else if !is_neg
        && signed
        && (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0
    {
        // Positive signed value whose MSB is 1 needs a leading 0x00 byte so it is not read as negative.
        be_bytes.insert(0, 0);
    }

    // Fit or validate against fixed `num_bytes` when requested.
    if let Some(target_len) = num_bytes {
        // Choose sign-extension fill byte (`0xFF` for negative, `0x00` for non-negative).
        let fill_byte = if is_neg { 0xFF } else { 0x00 };
        if be_bytes.len() < target_len {
            // Sign-extend negative values with 0xFF or zero-extend positive values with 0x00.
            let pad = target_len.saturating_sub(be_bytes.len());
            let mut out = alloc::vec![fill_byte; pad];
            out.extend_from_slice(&be_bytes);
            be_bytes = out;
        } else if be_bytes.len() > target_len {
            // Truncation is valid only if dropped leading bytes are redundant sign/zero extensions.
            let drop = be_bytes.len().saturating_sub(target_len);
            let dropped = be_bytes.get(..drop).unwrap_or(&[]);
            let kept_msb = be_bytes.get(drop).copied().unwrap_or(0);
            let fits = if signed && is_neg {
                // Signed negative: dropped bytes must be 0xFF and new MSB must retain sign bit 1.
                dropped.iter().all(|&b| b == 0xFF) && (kept_msb & 0x80) != 0
            } else if signed {
                // Signed positive: dropped bytes must be 0x00 and new MSB must retain sign bit 0.
                dropped.iter().all(|&b| b == 0x00) && (kept_msb & 0x80) == 0
            } else {
                // Unsigned: all dropped high bytes must simply be zero.
                dropped.iter().all(|&b| b == 0x00)
            };
            // Report unparse overflow if significant leading bits would be truncated.
            if !fits {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Decimal value '{}' overflows {} bytes",
                        digits, target_len
                    ),
                ));
            }
            be_bytes = be_bytes.get(drop..).unwrap_or(&[]).to_vec();
        }
    }

    // Reverse into little-endian byte order if requested.
    if !is_be {
        be_bytes.reverse();
    }
    Ok(be_bytes)
}
