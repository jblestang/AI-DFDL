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

mod calendar;
mod decimal_packed;
mod scalars;

extern crate alloc;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::{ExprOrigin, SemanticTerm};
use dfdl_sir::types::{BinaryFloatRep, BinaryNumberRep, LengthKind, LengthUnits};

pub(crate) use scalars::binary_value_fits_exact_bits;
use scalars::*;

/// Constraints passed to `UnparserEngine::validate_binary_value_constraints`.
pub(super) struct BinaryValueConstraints<'a> {
    pub(super) simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    pub(super) is_string_type: bool,
    pub(super) requested_bits_opt: Option<usize>,
    pub(super) eff_signed: bool,
    pub(super) rt_len_err_kind: DFDLErrorKind,
    pub(super) rt_len_prefix: &'a str,
}

/// Format parameters passed to `UnparserEngine::unparse_binary_decimal`.
pub(super) struct BinaryDecimalSpec {
    pub(super) requested_bits_opt: Option<usize>,
    pub(super) eff_vp: i32,
    pub(super) eff_signed: bool,
    pub(super) eff_byte_order: ByteOrder,
    pub(super) needs_byte_swap: bool,
}

pub(crate) use crate::framing::NibblePackedSpec;

impl<'a> UnparserEngine<'a> {
    /// Classifies binary length failures as runtime `Unparse` errors for prefixed or
    /// expression-driven lengths and static `SchemaDefinition` errors otherwise.
    #[inline]
    pub(super) fn binary_length_error_context(
        &self,
        term: &SemanticTerm,
        eff_len_kind: LengthKind,
    ) -> (DFDLErrorKind, &'static str) {
        let runtime_or_prefixed_len = eff_len_kind == LengthKind::Prefixed
            || self
                .schema
                .term_expr_ast(term.id, ExprOrigin::Length)
                .is_some();
        if runtime_or_prefixed_len {
            (DFDLErrorKind::Unparse, "Unparse Error")
        } else {
            (DFDLErrorKind::SchemaDefinition, "Schema Definition Error")
        }
    }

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
    pub(super) fn resolve_binary_float_rep(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<BinaryFloatRep> {
        let origin = ExprOrigin::DynamicProperty("binaryFloatRep");
        // Evaluate compiled XPath/DFDL expression if `binaryFloatRep` is dynamic.
        if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
            let schema = self.schema;
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, origin);
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            let s = alloc::format!("{}", val);
            dfdl_sir::common::parse_binary_float_rep(&s)
        } else {
            // Otherwise read the static property (defaults to IEEE-754 if omitted).
            Ok(term
                .binary_format(self.schema)
                .map(|b| b.binary_float_rep)
                .unwrap_or_default())
        }
    }

    /// Validates constraints and dispatches binary unparsing guided by [`PhysicalCodecPlan`](dfdl_sir::semantic::PhysicalCodecPlan)
    /// when a simple type or precomputed plan is available.
    ///
    /// Resolves effective signedness, virtual decimal point, explicit bit length, and byte-swap
    /// requirements, validates framing and range constraints via
    /// `validate_binary_value_constraints`, handles nibble-packed representations (`packed`,
    /// `ibm4690Packed`, `bcd`), and finally dispatches to the type-specific writer.
    ///
    /// # Arguments
    ///
    /// - `precomputed_plan`: Optional compile-time [`PhysicalCodecPlan`](dfdl_sir::semantic::PhysicalCodecPlan)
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
    /// Test-helper wrapper exposing `unparse_binary_value_with_plan` to sibling crate unit tests.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn unparse_binary_value_with_plan_for_test(
        &mut self,
        precomputed_plan: Option<&dfdl_sir::semantic::PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        self.unparse_binary_value_with_plan(precomputed_plan, val, term, simple_type)
    }

    pub(crate) fn unparse_binary_value_with_plan(
        &mut self,
        precomputed_plan: Option<&dfdl_sir::semantic::PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        use dfdl_sir::semantic::PhysicalCodecPlan;

        // Extract schema binary format defaults: decimalSigned defaults to true, virtual point to 0.
        let bf_opt = term.binary_format(self.schema);
        let decimal_signed = bf_opt.is_none_or(|b| b.decimal_signed);
        let virtual_point = bf_opt.map_or(0, |b| b.binary_decimal_virtual_point);
        let eff_len_kind = self.eff_length_kind(term);

        // Determine if the element is xs:string (either by schema type or dynamic value fallback).
        let is_string_type = simple_type == Some(dfdl_core::infoset::DfdlSimpleType::String)
            || (simple_type.is_none() && matches!(val, DfdlValue::String(_)));
        // Convert explicit/prefixed length to bits; `Characters` is converted to bytes here so
        // `validate_binary_value_constraints` can reject it cleanly for non-string types.
        let requested_bits_opt =
            self.resolve_explicit_length(term)?
                .map(|len| match term.framing.length_units {
                    LengthUnits::Bits => len,
                    LengthUnits::Bytes | LengthUnits::Characters => len.saturating_mul(8),
                });
        // Resolve effective signedness: unsigned integer XSD types are always unsigned regardless
        // of `dfdl:decimalSigned`, while `xs:decimal`/`xs:integer` follow `decimal_signed`.
        let eff_signed = match simple_type {
            Some(st) => dfdl_core::util::effective_binary_signed(st, decimal_signed),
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
            Some(st) => dfdl_core::util::effective_virtual_point(st, virtual_point),
            None => virtual_point,
        };
        // Dynamic length expressions and prefixed lengths defer length errors to Unparse time
        // rather than reporting static Schema Definition Errors.
        let (rt_len_err_kind, rt_len_prefix) = self.binary_length_error_context(term, eff_len_kind);

        // Run upfront framing, length-unit, and integer bit-range checks before emitting any bits.
        self.validate_binary_value_constraints(
            val,
            term,
            &BinaryValueConstraints {
                simple_type,
                is_string_type,
                requested_bits_opt,
                eff_signed,
                rt_len_err_kind,
                rt_len_prefix,
            },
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
        let needs_byte_swap = dfdl_kernel::shared::binary_scalar::needs_byte_swap_unparse(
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
                    dfdl_core::util::order_integer_bytes_unparse(
                        raw_u64,
                        bits,
                        ByteOrder::LittleEndian,
                    )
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
            DfdlValue::HexBinary(b) => self.unparse_binary_hex_binary(b, term, requested_bits_opt),
            // String value unparsed under binary representation (blob URI, hex bytes, numeric, or raw bytes).
            DfdlValue::String(s) => {
                if term.framing.is_blob {
                    let clean = s.trim();
                    if crate::element::validation::is_file_blob_uri(clean) {
                        #[cfg(feature = "std")]
                        {
                            use crate::element::validation::{
                                read_file_blob_bytes, BlobReadError, DEFAULT_MAX_BLOB_READ_BYTES,
                            };
                            // Tighten the read cap to the strictest active schema/explicit bound.
                            let mut cap = DEFAULT_MAX_BLOB_READ_BYTES;
                            let mut cap_is_schema_limit = false;
                            if let Some(max_len) = self.schema.max_hex_binary_length_in_bytes() {
                                if max_len < cap {
                                    cap = max_len;
                                    cap_is_schema_limit = true;
                                }
                            }
                            if let Some(bits) = requested_bits_opt {
                                let exp_bytes = bits.div_ceil(8);
                                if exp_bytes < cap {
                                    cap = exp_bytes;
                                    cap_is_schema_limit = true;
                                }
                            }
                            let blob_bytes =
                                read_file_blob_bytes(clean, cap).map_err(|err| match err {
                                    BlobReadError::OpenFailed => DFDLError::unparse(dfdl_core::UnparseKind::BlobReadFailed,
                                        &alloc::format!(
                                            "Unparse Error: Unable to open blob for reading: {}",
                                            clean
                                        ),
                                    ),
                                    BlobReadError::TooLarge(observed) => {
                                        if cap_is_schema_limit {
                                            DFDLError::unparse(dfdl_core::UnparseKind::BlobReadFailed,
                                                &alloc::format!(
                                                    "Unparse Error: Blob length (>= {} bytes) exceeds limit of {} bytes",
                                                    observed, cap
                                                ),
                                            )
                                        } else {
                                            DFDLError::limit(dfdl_core::LimitKind::BlobSize,
                                                &alloc::format!(
                                                    "Implementation Limit: Blob size (>= {} bytes) exceeds maximum read limit of {} bytes",
                                                    observed, cap
                                                ),
                                            )
                                        }
                                    }
                                    BlobReadError::OutOfMemory => DFDLError::limit_static(dfdl_core::LimitKind::OutOfMemory,
                                        "Implementation Limit: Out of memory while reading blob payload",
                                    ),
                                })?;
                            return self.unparse_binary_hex_binary(
                                &blob_bytes,
                                term,
                                requested_bits_opt,
                            );
                        }
                        #[cfg(not(feature = "std"))]
                        {
                            return Err(DFDLError::unparse(
                                dfdl_core::UnparseKind::BlobReadFailed,
                                &alloc::format!(
                                    "Unparse Error: Unable to open blob for reading: {}",
                                    clean
                                ),
                            ));
                        }
                    }
                }
                self.unparse_binary_string(s, requested_bits_opt, needs_byte_swap)
            }
            // Arbitrary-precision decimal/integer value in two's-complement binary representation.
            DfdlValue::Decimal(s) => self.unparse_binary_decimal(
                s,
                term,
                BinaryDecimalSpec {
                    requested_bits_opt,
                    eff_vp,
                    eff_signed,
                    eff_byte_order,
                    needs_byte_swap,
                },
            ),
            // Calendar `xs:dateTime`: format canonical ISO string into stack buffer and encode.
            DfdlValue::DateTime(dt) => {
                let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
                self.unparse_binary_calendar_val(val, dt.as_str_in(&mut cal_buf), term)
            }
            // Calendar `xs:date`: format canonical ISO date into stack buffer and encode.
            DfdlValue::Date(d) => {
                let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
                self.unparse_binary_calendar_val(val, d.as_str_in(&mut cal_buf), term)
            }
            // Calendar `xs:time`: format canonical ISO time into stack buffer and encode.
            DfdlValue::Time(t) => {
                let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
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
    pub(super) fn validate_binary_value_constraints(
        &self,
        val: &DfdlValue,
        term: &SemanticTerm,
        spec: &BinaryValueConstraints<'_>,
    ) -> DFDLResult<()> {
        let BinaryValueConstraints {
            simple_type,
            is_string_type,
            requested_bits_opt,
            eff_signed,
            rt_len_err_kind,
            rt_len_prefix,
        } = *spec;
        let eff_len_kind = self.eff_length_kind(term);
        let bin_num_rep = term
            .binary_format(self.schema)
            .map_or(BinaryNumberRep::Binary, |b| b.binary_number_rep);
        // DFDL §12.3.5: lengthUnits="characters" applies only to text or string representations.
        if !is_string_type
            && term.framing.length_units == LengthUnits::Characters
            && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Prefixed)
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed with non-string binary representation",
            ));
        }
        // DFDL §12.3.1: Binary numbers (`binary`), floats, and booleans cannot be delimited or endOfParent.
        if matches!(
            eff_len_kind,
            LengthKind::Delimited | LengthKind::EndOfParent
        ) {
            // Identify numeric elements via either resolved XSD type or runtime `DfdlValue` variant.
            let is_bin_num = simple_type.is_some_and(dfdl_core::util::is_binary_number_type)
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
                return Err(DFDLError::sde(dfdl_core::SdeKind::IncompatiblePropertyForType,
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
            && simple_type != Some(dfdl_core::infoset::DfdlSimpleType::HexBinary)
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::IncompatiblePropertyForType,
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
                    return Err(DFDLError::from_class(
                        dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange)
                            .project_to_kind(rt_len_err_kind),
                        &msg,
                    ));
                }

                // Signed binary numbers require >= 2 bits (sign + magnitude) unless 1-bit signed is allowed.
                if is_signed_int
                    && bits < 2
                    && (bits == 0 || self.schema.disallow_signed_integer_length_1bit())
                {
                    let msg = alloc::format!(
                        "{}: signed binary number: minimum length is 2 bit(s), but {} out of range",
                        rt_len_prefix,
                        bits
                    );
                    return Err(DFDLError::from_class(
                        dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange)
                            .project_to_kind(rt_len_err_kind),
                        &msg,
                    ));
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
                        rt_len_prefix,
                        bits,
                        min_bits,
                        max_bits,
                        type_name
                    );
                    return Err(DFDLError::from_class(
                        dfdl_core::ErrorClass::default_for(rt_len_err_kind),
                        &msg,
                    ));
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
}
