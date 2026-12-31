//! Scalar wire-codec and XSD facet compilation helpers (`build_scalar_op`).
//!
//! # Architecture Role
//!
//! Translates `PhysicalCodecPlan` and `CompiledValidationPlan` metadata into compact,
//! zero-allocation `ScalarCheckOp` instructions with precompiled numeric ranges,
//! enumerations, regex patterns, and ASCII trimming/padding specs.
//!
//! # Key Invariants
//!
//! - **`dfdlx:repType` unwrapping**: unwraps `PhysicalCodecPlan::RepType` wrappers so wire
//!   bit extraction uses the underlying representation codec while logical facets and
//!   `repValues` membership checks stay attached to the element.
//! - **Exact constant typing**: `dfdl_val_to_scalar_const` and `parse_facet_const` map every
//!   `fixed` and `enumeration` value into the exact `WireKind` domain (integer `i128`,
//!   IEEE 754 `f64`, boolean, raw hex bytes, or ASCII text) or reject incompatible types.
//! - **No runtime regex compilation**: XSD `pattern` facets are validated and precompiled
//!   into `DfdlRegex` instances once during plan construction.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types and Facets)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facet Constraints)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::ValueSlotId;
use dfdl_sir::semantic::{
    CapabilityDiagnostic, CompiledValidationPlan, FramingPlan, LoweredValidationConstraints,
    PhysicalCodecPlan, RuntimeValue, SemanticTerm, UnsupportedReason,
};

use super::lower::LowerCtx;
use super::{ScalarCheckOp, ScalarConst, ScalarRange, WireKind};

/// Lowers a single scalar element's physical codec and XSD/DFDL validation constraints
/// into a self-contained `ScalarCheckOp`.
///
/// Unwraps `PhysicalCodecPlan::RepType` wrappers so the underlying wire decoder is used
/// for bit extraction while `dfdlx:repValues` and logical `fixed` constraints are
/// compiled alongside it.
///
/// # Arguments
///
/// * `term` - Owning `SemanticTerm` (used for diagnostics and `term.id`).
/// * `logical_type` - Logical `DfdlSimpleType` of the element.
/// * `framing` - Term `FramingPlan` providing `length_kind`, `byte_order`, and `bit_order`.
/// * `codec` - Lowered `PhysicalCodecPlan` for the element or its `repType`.
/// * `vplan` - Compiled validation plan holding `fixed_value` and restriction facets.
/// * `bit_offset` - Exact 0-based start bit offset in the active wire layout.
/// * `retain_slot` - Optional `ValueSlotId` if a downstream choice reads this scalar.
///
/// # Returns
///
/// A fully precompiled `ScalarCheckOp` ready for direct runtime execution.
///
/// # Errors
///
/// Returns `CapabilityDiagnostic` when:
/// - `byteOrder` is a dynamic expression rather than `RuntimeValue::Static`.
/// - `BinaryHex` or `TextString` lacks a static fixed bit length.
/// - The codec or logical facet values cannot be represented under the resolved `WireKind`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types and facets)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facet constraints)
pub(crate) fn build_scalar_op(
    ctx: &LowerCtx<'_>,
    term: &SemanticTerm,
    logical_type: DfdlSimpleType,
    framing: &FramingPlan,
    codec: &PhysicalCodecPlan,
    vplan: &CompiledValidationPlan,
    retain_slot: Option<ValueSlotId>,
) -> Result<ScalarCheckOp, CapabilityDiagnostic> {
    let schema = ctx.schema;
    let bit_offset = ctx.cursor;
    let label = term.name.local_name.as_str();
    // Unwrap dfdlx:repType aliases to inspect the physical wire codec and wire simple type.
    let (wire_plan, wire_st) = match codec {
        PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        } => (wire_plan.as_ref(), rep_simple_type.unwrap_or(logical_type)),
        other => (other, logical_type),
    };

    // Resolve bit width, static byte/bit ordering, and runtime WireKind decoder.
    let (bit_length, byte_order, bit_order, wire_kind) = match wire_plan {
        PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed,
            implicit_bits,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            // Portable validator plans require a statically resolved byte order.
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            // `simple_type` is validated against explicit bit width and 1-bit signed rule (`AUD-02`).
            let default_bits = match simple_type {
                DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 8,
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
                _ => usize::from(*implicit_bits),
            };
            let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
            if bits == 0
                || bits > default_bits
                || (*signed && bits == 1 && schema.disallow_signed_integer_length_1bit())
            {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::UnsupportedSimpleType(*simple_type),
                });
            }
            (bits, bo, *bit_order, WireKind::Int { signed: *signed })
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            // IEEE 754 binary64 uses 64 bits; binary32 uses 32 bits. Reject mismatched explicit widths (`AUD-H04`).
            let (expected_bits, wk) = if *is_double {
                (64usize, WireKind::Float64)
            } else {
                (32usize, WireKind::Float32)
            };
            if explicit_bits.is_some_and(|eb| eb != expected_bits) {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::UnsupportedSimpleType(wire_st),
                });
            }
            (expected_bits, bo, *bit_order, wk)
        }
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            // DFDL §13.10: implicit binary boolean width defaults to 32 bits.
            (
                explicit_bits.unwrap_or(32),
                bo,
                *bit_order,
                WireKind::Bool {
                    true_rep: *true_rep,
                    false_rep: *false_rep,
                },
            )
        }
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            byte_order,
            ..
        } => {
            // HexBinary requires an explicit static bit length in portable validator mode.
            let bits = explicit_bits.ok_or_else(|| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            })?;
            // Reject widths exceeding configured `max_hex_binary_length_in_bytes` tunable (`AUD-H04`).
            if let Some(max_bytes) = schema.max_hex_binary_length_in_bytes() {
                if bits.div_ceil(8) > max_bytes {
                    return Err(CapabilityDiagnostic {
                        term_id: term.id,
                        term_name: alloc::string::String::from(label),
                        reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                    });
                }
            }
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            (bits, bo, framing.bit_order, WireKind::HexBinary)
        }
        PhysicalCodecPlan::TextString {
            fixed_bit_length,
            string_as_xml,
            ..
        } => {
            if *string_as_xml {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::NonBinaryRepresentation,
                });
            }
            // Fixed-length plain ASCII strings require a statically known bit width.
            let bits = fixed_bit_length.ok_or_else(|| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            })?;
            // Under `encodingErrorPolicy="replace"`, bytes >= 0x80 decode to U+FFFD; decline
            // validator eligibility when `fixed` or `enumeration` facets must compare replaced text.
            let has_text_constraints = vplan
                .constraints
                .as_deref()
                .is_some_and(|c| c.fixed_value.is_some() || !c.enumeration().is_empty());
            if !framing.encoding_error_policy_error && has_text_constraints {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::NonBinaryRepresentation,
                });
            }
            (
                bits,
                framing.byte_order,
                framing.bit_order,
                WireKind::AsciiString,
            )
        }
        _ => {
            return Err(CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedSimpleType(wire_st),
            });
        }
    };

    // DFDL §11.4: bigEndian + leastSignificantBitFirst is invalid for binary primitives (`AUD-M07`).
    if !matches!(wire_kind, WireKind::AsciiString)
        && byte_order == ByteOrder::BigEndian
        && bit_order == BitOrder::LeastSignificantBitFirst
    {
        return Err(CapabilityDiagnostic {
            term_id: term.id,
            term_name: alloc::string::String::from(label),
            reason: UnsupportedReason::UnsupportedByteOrBitOrder,
        });
    }

    let constraints = vplan.constraints.as_deref();
    // Fail-closed for `dfdlx:repType` elements that carry logical `@fixed`, numeric ranges, or a
    // narrowing logical `xs:enumeration` (one that rejects a reachable `repValues` logical label or
    // constrains an empty `repValues` table) so the general engine validates mapped logical values
    // (`AUD-02`). Standard `repType` enums where every `repValues` logical label is present in
    // `enumeration` remain eligible.
    if matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        let has_logical_constraints = constraints.is_some_and(|c| {
            let has_fixed_or_range = c.fixed_value.is_some()
                || c.min_inclusive().is_some()
                || c.max_inclusive().is_some()
                || c.min_exclusive().is_some()
                || c.max_exclusive().is_some();
            if has_fixed_or_range {
                return true;
            }
            let enums = c.enumeration();
            if enums.is_empty() {
                return false;
            }
            let rv_num = c.rep_values_numeric();
            let rv_str = c.rep_values();
            if rv_num.is_empty() && rv_str.is_empty() {
                return true;
            }
            let num_narrowed = rv_num
                .iter()
                .any(|(_, logical)| !enums.iter().any(|e| e == logical));
            let str_narrowed = rv_str
                .iter()
                .any(|(logical, _)| !enums.iter().any(|e| e == logical));
            num_narrowed || str_narrowed
        });
        if has_logical_constraints {
            return Err(CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
            });
        }
    }
    // Precompile `xs:element/@fixed` against the resolved WireKind.
    let fixed = constraints
        .and_then(|c| c.fixed_value.as_ref())
        .map(|dv| dfdl_val_to_scalar_const(dv, wire_kind))
        .transpose()
        .map_err(|()| CapabilityDiagnostic {
            term_id: term.id,
            term_name: alloc::string::String::from(label),
            reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
        })?;

    // For dfdlx:repType elements, precompile the allowed integer wire codes (`repValues`).
    // Prefer pre-parsed numeric pairs (`rep_values_numeric`), falling back to parsing
    // raw string wire tokens when only lexical pairs are populated.
    let rep_values = if matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        let mut rv = Vec::new();
        if let Some(c) = constraints {
            let rv_num = c.rep_values_numeric();
            if !rv_num.is_empty() {
                rv.reserve(rv_num.len());
                for &(wire_i, _) in rv_num {
                    rv.push(i128::from(wire_i));
                }
            } else {
                let rv_strs = c.rep_values();
                rv.reserve(rv_strs.len());
                for (_, rep_str) in rv_strs {
                    let parsed =
                        rep_str
                            .trim()
                            .parse::<i128>()
                            .map_err(|_| CapabilityDiagnostic {
                                term_id: term.id,
                                term_name: alloc::string::String::from(label),
                                reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                            })?;
                    rv.push(parsed);
                }
            }
        }
        Some(rv)
    } else {
        None
    };

    // Logical enumeration applies directly against parsed logical/wire representation when not RepType
    // (for RepType without separate logical enum restriction, enumeration mirrors rep_values).
    let enumeration = if !matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        if let Some(raw_enums) = constraints
            .map(|c| c.enumeration())
            .filter(|e| !e.is_empty())
        {
            let mut enums = Vec::with_capacity(raw_enums.len());
            // Parse each lexical enumeration member into a WireKind-typed ScalarConst.
            for raw in raw_enums {
                enums.push(parse_facet_const(raw, wire_kind).map_err(|()| {
                    CapabilityDiagnostic {
                        term_id: term.id,
                        term_name: alloc::string::String::from(label),
                        reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                    }
                })?);
            }
            Some(enums)
        } else {
            None
        }
    } else {
        None
    };

    // Precompile inclusive/exclusive numeric facets if present; `.transpose().flatten()`
    // propagates facet parse errors while collapsing absent range facets to None.
    let range = constraints
        .map(|c| compile_scalar_range(c, wire_kind))
        .transpose()
        .map_err(|()| CapabilityDiagnostic {
            term_id: term.id,
            term_name: alloc::string::String::from(label),
            reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
        })?
        .flatten();

    Ok(ScalarCheckOp {
        term_id: term.id,
        bit_offset,
        bit_length,
        byte_order,
        bit_order,
        wire_kind,
        retain_slot,
        fixed,
        enumeration,
        range,
        rep_values,
        error_on_non_ascii: framing.encoding_error_policy_error,
        text_constraints: None,
        fatal_facets: false,
    })
}

/// Converts a pre-parsed `DfdlValue` (such as `xs:element/@fixed`) into a `ScalarConst`
/// compatible with `wire_kind`.
///
/// # Arguments
///
/// * `val` - Typed or lexical `DfdlValue` extracted from schema constraints.
/// * `wire_kind` - Target physical `WireKind` used to normalize the constant.
///
/// # Returns
///
/// `Ok(ScalarConst)` matching `wire_kind`.
///
/// # Errors
///
/// Returns `Err(())` if `val` cannot be coerced or parsed into the target `wire_kind`
/// (e.g., non-hex string for `HexBinary` or mismatched variant).
fn dfdl_val_to_scalar_const(val: &DfdlValue, wire_kind: WireKind) -> Result<ScalarConst, ()> {
    match wire_kind {
        WireKind::Int { .. } => match val {
            // Widen all signed and unsigned integer DfdlValue variants losslessly to i128.
            DfdlValue::Byte(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedByte(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Short(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedShort(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Int(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedInt(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Long(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedLong(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::String(s) => s
                .trim()
                .parse::<i128>()
                .map(ScalarConst::Int)
                .map_err(|_| ()),
            _ => Err(()),
        },
        WireKind::Float32 => match val {
            // Match single-precision IEEE 754 rounding so `0.1f32` matches `fixed="0.1"`.
            DfdlValue::Float(v) => Ok(ScalarConst::Float(f64::from(*v))),
            DfdlValue::Double(v) => Ok(ScalarConst::Float(f64::from(*v as f32))),
            DfdlValue::String(s) => s
                .trim()
                .parse::<f32>()
                .map(|v| ScalarConst::Float(f64::from(v)))
                .map_err(|_| ()),
            _ => Err(()),
        },
        WireKind::Float64 => match val {
            DfdlValue::Float(v) => Ok(ScalarConst::Float(f64::from(*v))),
            DfdlValue::Double(v) => Ok(ScalarConst::Float(*v)),
            DfdlValue::String(s) => s
                .trim()
                .parse::<f64>()
                .map(ScalarConst::Float)
                .map_err(|_| ()),
            _ => Err(()),
        },
        WireKind::Bool { .. } => match val {
            DfdlValue::Boolean(b) => Ok(ScalarConst::Bool(*b)),
            // XML Schema boolean lexical space accepts both "true"/"false" and "1"/"0".
            DfdlValue::String(s) => match s.trim() {
                "true" | "1" => Ok(ScalarConst::Bool(true)),
                "false" | "0" => Ok(ScalarConst::Bool(false)),
                _ => Err(()),
            },
            _ => Err(()),
        },
        WireKind::HexBinary => match val {
            DfdlValue::HexBinary(bytes) => Ok(ScalarConst::Bytes(bytes.clone())),
            DfdlValue::String(s) => decode_hex_str(s.trim()).map(ScalarConst::Bytes),
            _ => Err(()),
        },
        WireKind::AsciiString => match val {
            // Preserve exact string bytes without trimming so whitespace-sensitive fixed
            // strings compare identically to wire bytes.
            DfdlValue::String(s) => Ok(ScalarConst::Text(s.as_bytes().to_vec())),
            _ => Err(()),
        },
    }
}

/// Parses a raw XSD `enumeration` facet lexical string into a `ScalarConst` matching
/// `wire_kind`.
///
/// Trims leading/trailing whitespace for numeric, boolean, and hex types, while
/// preserving exact raw bytes for `WireKind::AsciiString`.
///
/// # Arguments
///
/// * `raw` - Raw lexical facet string from `LoweredValidationConstraints::enumeration()`.
/// * `wire_kind` - Target physical `WireKind` governing lexical parsing.
///
/// # Returns
///
/// `Ok(ScalarConst)` when `raw` is valid in the target lexical space.
///
/// # Errors
///
/// Returns `Err(())` if parsing fails for integers, floats, booleans, or hex strings.
fn parse_facet_const(raw: &str, wire_kind: WireKind) -> Result<ScalarConst, ()> {
    let s = raw.trim();
    match wire_kind {
        WireKind::Int { .. } => s.parse::<i128>().map(ScalarConst::Int).map_err(|_| ()),
        WireKind::Float32 => s
            .parse::<f32>()
            .map(|v| ScalarConst::Float(f64::from(v)))
            .map_err(|_| ()),
        WireKind::Float64 => s.parse::<f64>().map(ScalarConst::Float).map_err(|_| ()),
        WireKind::Bool { .. } => match s {
            // Support both canonical ("true"/"false") and numeric ("1"/"0") XSD boolean tokens.
            "true" | "1" => Ok(ScalarConst::Bool(true)),
            "false" | "0" => Ok(ScalarConst::Bool(false)),
            _ => Err(()),
        },
        WireKind::HexBinary => decode_hex_str(s).map(ScalarConst::Bytes),
        // Preserve exact untrimmed bytes for string enumeration matching.
        WireKind::AsciiString => Ok(ScalarConst::Text(raw.as_bytes().to_vec())),
    }
}

/// Compiles XSD inclusive/exclusive numeric range facets (`minInclusive`,
/// `maxInclusive`, `minExclusive`, `maxExclusive`) into a `ScalarRange`.
///
/// # Arguments
///
/// * `facets` - Lowered XSD/DFDL validation constraints for the scalar element.
/// * `wire_kind` - Physical `WireKind` (`Int`, `Float32`, or `Float64` when bounds exist).
///
/// # Returns
///
/// `Ok(Some(range))` when at least one numeric bound is active, or `Ok(None)` when no
/// range facets are declared.
///
/// # Errors
///
/// Returns `Err(())` if range facets are attached to a non-numeric `WireKind` or if any
/// bound string fails `i128`/`f64` parsing.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Numeric range facets)
fn compile_scalar_range(
    facets: &LoweredValidationConstraints,
    wire_kind: WireKind,
) -> Result<Option<ScalarRange>, ()> {
    // Fast path: skip allocation/parsing when no range facets are declared.
    if facets.min_inclusive().is_none()
        && facets.max_inclusive().is_none()
        && facets.min_exclusive().is_none()
        && facets.max_exclusive().is_none()
    {
        return Ok(None);
    }
    let mut range = ScalarRange::default();
    match wire_kind {
        WireKind::Int { .. } => {
            // Trim whitespace around lexical integer bounds and parse into signed i128.
            if let Some(v) = facets.min_inclusive() {
                range.min_i128_inc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(v) = facets.max_inclusive() {
                range.max_i128_inc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(v) = facets.min_exclusive() {
                range.min_i128_exc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(v) = facets.max_exclusive() {
                range.max_i128_exc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
        }
        WireKind::Float32 => {
            // Parse lexical bounds as `f32` first so `0.1f32` compares identically to `min/max`.
            if let Some(v) = facets.min_inclusive() {
                range.min_f64_inc = Some(f64::from(v.trim().parse::<f32>().map_err(|_| ())?));
            }
            if let Some(v) = facets.max_inclusive() {
                range.max_f64_inc = Some(f64::from(v.trim().parse::<f32>().map_err(|_| ())?));
            }
            if let Some(v) = facets.min_exclusive() {
                range.min_f64_exc = Some(f64::from(v.trim().parse::<f32>().map_err(|_| ())?));
            }
            if let Some(v) = facets.max_exclusive() {
                range.max_f64_exc = Some(f64::from(v.trim().parse::<f32>().map_err(|_| ())?));
            }
        }
        WireKind::Float64 => {
            // Parse lexical floating-point bounds as IEEE 754 binary64 values.
            if let Some(v) = facets.min_inclusive() {
                range.min_f64_inc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
            if let Some(v) = facets.max_inclusive() {
                range.max_f64_inc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
            if let Some(v) = facets.min_exclusive() {
                range.min_f64_exc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
            if let Some(v) = facets.max_exclusive() {
                range.max_f64_exc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
        }
        // Range facets on non-numeric wire types (Bool, HexBinary, AsciiString) are unsupported.
        _ => return Err(()),
    }
    // Collapse back to None if no bound survived parsing.
    Ok(range.is_active().then_some(range))
}

/// Decodes an even-length hexadecimal string (case-insensitive) into raw bytes.
///
/// Used when compiling `xs:hexBinary` `fixed` and `enumeration` facet constants.
///
/// # Arguments
///
/// * `s` - Trimmed hexadecimal string (must have even byte length).
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing the decoded octets (high nibble first per byte pair).
///
/// # Errors
///
/// Returns `Err(())` if `s` has an odd length or contains any non-hexadecimal byte.
fn decode_hex_str(s: &str) -> Result<Vec<u8>, ()> {
    // Split into 2-byte pairs; reject odd-length hex strings via remainder check.
    let (chunks, remainder) = s.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(());
    }
    // Decode each two-character hex pair into one big-endian nibble-ordered byte.
    let mut out = Vec::with_capacity(chunks.len());
    for &[c0, c1] in chunks {
        let hi = hex_nibble(c0)?;
        let lo = hex_nibble(c1)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// Converts a single ASCII hexadecimal byte (`0-9`, `a-f`, `A-F`) into its 4-bit value
/// in `0..=15`.
///
/// # Arguments
///
/// * `b` - Single ASCII byte from a hexadecimal string.
///
/// # Returns
///
/// `Ok(u8)` in `0..=15` for valid hex digits.
///
/// # Errors
///
/// Returns `Err(())` for any non-hexadecimal ASCII byte.
#[inline]
const fn hex_nibble(b: u8) -> Result<u8, ()> {
    // Use saturating arithmetic so the const helper stays panic-free under all inputs.
    match b {
        b'0'..=b'9' => Ok(b.saturating_sub(b'0')),
        b'a'..=b'f' => Ok(b.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Ok(b.saturating_sub(b'A').saturating_add(10)),
        _ => Err(()),
    }
}
