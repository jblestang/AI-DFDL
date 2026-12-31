//! HIR-to-SIR lowering for `PhysicalCodecPlan`.

use crate::ir::{DfdlProp, ResolvedProperties};
use alloc::boxed::Box;
use dfdl_core::encoding::EncodingKind;
use dfdl_infoset::value::{
    effective_binary_signed, effective_virtual_point, is_binary_number_type,
};
use dfdl_infoset::DfdlSimpleType;
use dfdl_core::io::ByteOrder;
use dfdl_sir::semantic::{PhysicalCodecPlan, RuntimeValue, TermExprPlan};
use dfdl_sir::types::{
    BinaryFloatRep, BinaryNumberRep, LengthKind, LengthUnits, Representation, TextPadKind,
    TextTrimKind,
};
use dfdl_types::error::{DFDLError, DFDLResult};

/// Classifies an element's `PhysicalCodecPlan` from its schema simple type, resolved
/// properties, and pre-lowered expression plan, wrapping `dfdlx:repType` enumerations in
/// `PhysicalCodecPlan::RepType` and applying mandatory representation overrides (`xs:string`
/// to text, `xs:hexBinary` to binary).
///
/// # Arguments
///
/// - `simple_type`: Logical XSD/DFDL simple type of the element in the infoset.
/// - `props`: Fully inherited and defaulted DFDL `ResolvedProperties` for the element.
/// - `expr_plan`: Pre-lowered `TermExprPlan` supplying concrete `ExprId` handles for dynamic
///   `byteOrder`, `encoding`, and `binaryFloatRep` properties.
///
/// # Returns
///
/// A `PhysicalCodecPlan::RepType` wrapper when `dfdlx:repType` (or its resolved
/// `rep_simple_type`) is paired with non-empty `facets.rep_values`; otherwise the direct
/// wire `PhysicalCodecPlan` produced by `codec_from_wire_simple_type`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if a dynamic property expression lacks a
/// corresponding `ExprId` in `expr_plan`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`xs:string` / `xs:hexBinary` length & representation rules)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Numeric binary representations)
pub fn codec_from_simple_type(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<PhysicalCodecPlan> {
    // Wrap enumerations backed by `dfdlx:repType` only when at least one `repValues` mapping
    // exists; otherwise fall through to direct wire classification.
    if (props.rep_type().is_some() || props.rep_simple_type().is_some())
        && !props.facets.rep_values.is_empty()
    {
        // Fall back to `simple_type` when `rep_simple_type` was not separately resolved.
        let rep_simple_type = props.rep_simple_type();
        let eff_wire_st = rep_simple_type.unwrap_or(simple_type);
        let wire_plan = Box::new(codec_from_wire_simple_type(eff_wire_st, props, expr_plan)?);
        return Ok(PhysicalCodecPlan::RepType {
            logical_type: simple_type,
            rep_simple_type,
            wire_plan,
        });
    }
    codec_from_wire_simple_type(simple_type, props, expr_plan)
}

/// Classifies the wire `PhysicalCodecPlan` for `simple_type` with mandatory DFDL
/// representation overrides (without `RepType` wrapping).
///
/// # Arguments
///
/// - `simple_type`: Wire XSD/DFDL simple type to encode or decode.
/// - `props`: Resolved DFDL properties governing representation, length, encoding, and order.
/// - `expr_plan`: Pre-lowered `TermExprPlan` supplying concrete `ExprId` handles.
///
/// # Returns
///
/// A binary or text `PhysicalCodecPlan` variant matching the effective representation.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if a dynamic property expression lacks a
/// corresponding `ExprId` in `expr_plan`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`xs:string` is always text)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`xs:hexBinary` is always binary)
pub fn codec_from_wire_simple_type(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<PhysicalCodecPlan> {
    // Per DFDL 1.0, `xs:string` always has text representation and `xs:hexBinary` always has
    // binary representation, overriding any inherited `dfdl:representation` property.
    let eff_rep = if simple_type == DfdlSimpleType::String {
        Representation::Text
    } else if simple_type == DfdlSimpleType::HexBinary {
        Representation::Binary
    } else {
        props.representation
    };

    // Dispatch to the representation-specific classifier.
    match eff_rep {
        Representation::Binary => codec_from_binary_simple_type(simple_type, props, expr_plan),
        Representation::Text => codec_from_text_simple_type(simple_type, props, expr_plan),
    }
}

/// Classifies a binary `PhysicalCodecPlan` directly from `simple_type`, `props`, and `expr_plan`.
///
/// Used both by `codec_from_simple_type` and by standalone binary codec tests that supply
/// `ResolvedProperties` directly without a `CompiledTerm`.
///
/// # Arguments
///
/// - `simple_type`: Target simple type to classify under binary representation rules.
/// - `props`: Resolved DFDL properties providing `binaryNumberRep`, `lengthKind`, `length`,
///   `lengthUnits`, `byteOrder`, `bitOrder`, `binaryFloatRep`, and boolean/calendar reps.
/// - `expr_plan`: Pre-lowered `TermExprPlan` supplying concrete `ExprId` handles.
///
/// # Returns
///
/// One of the `Binary*` variants of `PhysicalCodecPlan`. Note that `is_binary_number_type`
/// intercepts packed and BCD formats (`Packed`, `Ibm4690Packed`, `Bcd`) before standard
/// two's-complement / arbitrary-precision binary dispatch.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if `byteOrder` or `binaryFloatRep` is an
/// expression without a corresponding `ExprId` in `expr_plan`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`, `dfdl:bitOrder`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryNumberRep`, `dfdl:decimalSigned`, `dfdl:binaryDecimalVirtualPoint`)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanTrueRep`, `dfdl:binaryBooleanFalseRep`)
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (`dfdl:binaryCalendarRep`)
pub fn codec_from_binary_simple_type(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<PhysicalCodecPlan> {
    // Precompute shared length and endianness descriptors across binary variants.
    let explicit_bits = compute_static_explicit_bits(props);
    let dynamic_length = is_dynamic_binary_length(props);
    let byte_order = resolve_byte_order_prop(props, expr_plan)?;
    let bit_order = props.bit_order;

    // Integer and decimal types check `dfdl:binaryNumberRep` first because `packed`,
    // `ibm4690Packed`, and `bcd` override standard fixed-width integer/decimal layouts.
    if is_binary_number_type(simple_type) {
        match props.binary_number_rep {
            BinaryNumberRep::Packed | BinaryNumberRep::Ibm4690Packed => {
                // IBM packed decimal: `virtual_point` applies only to `xs:decimal` (0 otherwise).
                return Ok(PhysicalCodecPlan::BinaryPacked {
                    simple_type,
                    ibm4690: props.binary_number_rep == BinaryNumberRep::Ibm4690Packed,
                    signed: effective_binary_signed(simple_type, props.decimal_signed),
                    virtual_point: effective_virtual_point(
                        simple_type,
                        props.binary_decimal_virtual_point,
                    ),
                });
            }
            BinaryNumberRep::Bcd => {
                // Unsigned BCD: nibble digits, optional virtual decimal point for `xs:decimal`.
                return Ok(PhysicalCodecPlan::BinaryBcd {
                    simple_type,
                    virtual_point: effective_virtual_point(
                        simple_type,
                        props.binary_decimal_virtual_point,
                    ),
                });
            }
            // `BinaryNumberRep::Binary` falls through to the simple-type match below.
            BinaryNumberRep::Binary => {}
        }
    }

    // Standard binary layouts keyed by `DfdlSimpleType` with DFDL implicit bit widths.
    let plan = match simple_type {
        // 8-bit signed integer (`xs:byte`).
        DfdlSimpleType::Byte => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: true,
            implicit_bits: 8,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 8-bit unsigned integer (`xs:unsignedByte`).
        DfdlSimpleType::UnsignedByte => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: false,
            implicit_bits: 8,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 16-bit signed integer (`xs:short`).
        DfdlSimpleType::Short => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: true,
            implicit_bits: 16,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 16-bit unsigned integer (`xs:unsignedShort`).
        DfdlSimpleType::UnsignedShort => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: false,
            implicit_bits: 16,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 32-bit signed integer (`xs:int`).
        DfdlSimpleType::Int => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: true,
            implicit_bits: 32,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 32-bit unsigned integer (`xs:unsignedInt`).
        DfdlSimpleType::UnsignedInt => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: false,
            implicit_bits: 32,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 64-bit signed integer (`xs:long`).
        DfdlSimpleType::Long => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: true,
            implicit_bits: 64,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // 64-bit unsigned integer (`xs:unsignedLong`).
        DfdlSimpleType::UnsignedLong => PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed: false,
            implicit_bits: 64,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // Unbounded binary integers and fixed-point binary decimals (`xs:decimal` consults
        // `decimal_signed` and `binary_decimal_virtual_point`; integer subtypes clamp virtual
        // point to 0 and force signedness from the XSD type).
        DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
            PhysicalCodecPlan::BinaryDecimalOrBigInt {
                simple_type,
                signed: effective_binary_signed(simple_type, props.decimal_signed),
                virtual_point: effective_virtual_point(
                    simple_type,
                    props.binary_decimal_virtual_point,
                ),
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            }
        }
        // 32-bit `xs:float` or 64-bit `xs:double` (IEEE 754 or IBM 390 hex float).
        DfdlSimpleType::Float | DfdlSimpleType::Double => PhysicalCodecPlan::BinaryFloat {
            is_double: simple_type == DfdlSimpleType::Double,
            float_rep: resolve_float_rep_prop(props, expr_plan)?,
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // Binary boolean comparing integer bit patterns against true/false rep values.
        DfdlSimpleType::Boolean => PhysicalCodecPlan::BinaryBoolean {
            true_rep: props.binary_boolean_true_rep(),
            false_rep: props.binary_boolean_false_rep(),
            explicit_bits,
            dynamic_length,
            byte_order,
            bit_order,
        },
        // Opaque binary octet stream (`xs:hexBinary`).
        DfdlSimpleType::HexBinary => PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            byte_order,
        },
        // Binary calendar representation (`binarySeconds`, `binaryMilliseconds`, or packed/BCD).
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            PhysicalCodecPlan::BinaryCalendar {
                simple_type,
                rep: props.binary_calendar_rep(),
            }
        }
        // Direct binary-mode string carrier when `from_binary_simple_type` is called explicitly.
        DfdlSimpleType::String => PhysicalCodecPlan::BinaryString { explicit_bits },
    };
    Ok(plan)
}

/// Classifies a text `PhysicalCodecPlan` from `simple_type`, `props`, and `expr_plan`.
///
/// Resolves character encoding (`RuntimeValue<EncodingKind>`) and effective trimming mode
/// (`PadChar` mapped to `Leading`/`Trailing`/`Both` via type-specific justification), then
/// constructs the matching `Text*` variant.
///
/// # Arguments
///
/// - `simple_type`: Target simple type to classify under text representation rules.
/// - `props`: Resolved DFDL properties providing `encoding`, `textTrimKind`, `textPadKind`,
///   `lengthKind`, `lengthUnits`, `textNumberRep`, `textStandardBase`, and string facets.
/// - `expr_plan`: Pre-lowered `TermExprPlan` supplying concrete `ExprId` handles.
///
/// # Returns
///
/// One of the `Text*` variants of `PhysicalCodecPlan`. Numeric simple types fall into the
/// `_` arm producing `TextNumber`, with `text_standard_base` safely narrowed to `u8`
/// (defaulting to base `10` if out of `u8` range).
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if `encoding` is an expression without a
/// corresponding `ExprId` in `expr_plan`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind`, `dfdl:textPadKind`)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`xs:string` properties)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textNumberRep`, `dfdl:textStandardBase`)
pub fn codec_from_text_simple_type(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<PhysicalCodecPlan> {
    let encoding = resolve_encoding_prop(props, expr_plan)?;
    let trim_kind = props.effective_trim_kind(simple_type);

    let plan = match simple_type {
        DfdlSimpleType::String => {
            // Compute fixed bit width for JIT/fast-path fixed-length string codecs.
            let fixed_bit_length = compute_fixed_text_bit_length(simple_type, props);
            // Plain raw text eligibility requires static ASCII, ISO-8859-1 (byte-transparent
            // for raw-copy JIT per `AUD-H04`), or byte/bit-measured UTF-8 with no sub-byte char
            // widths, trimming, padding, or specified-length truncation.
            // `encodingErrorPolicy` is checked per backend via `FramingPlan::encoding_error_policy_error`.
            let is_plain_raw_text = !props.encoding_prop.is_expression()
                && (props.encoding == EncodingKind::Ascii
                    || props.encoding == EncodingKind::Iso8859_1
                    || (props.encoding == EncodingKind::Utf8
                        && props.length_units != LengthUnits::Characters))
                && props.encoding_char_bits.is_none()
                && props.text_trim_kind == TextTrimKind::None
                && props.text_pad_kind == TextPadKind::None
                && !props.truncate_specified_length_string;

            PhysicalCodecPlan::TextString {
                encoding,
                length_kind: props.length_kind,
                length_units: props.length_units,
                fixed_bit_length,
                is_plain_raw_text,
                trim_kind,
                string_as_xml: props.string_as_xml,
            }
        }
        DfdlSimpleType::Boolean => PhysicalCodecPlan::TextBoolean {
            encoding,
            trim_kind,
        },
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            PhysicalCodecPlan::TextCalendar {
                simple_type,
                encoding,
                trim_kind,
            }
        }
        DfdlSimpleType::HexBinary => {
            // DFDL 1.0 §13.12 forbids text representation on `xs:hexBinary`; reject instead of
            // lowering to the legacy `TextHexBinary` variant (kept for `dfdl-jit` match exhaustiveness) (`SF-08`).
            return Err(dfdl_types::error::DFDLError::sde_static(
                dfdl_types::SdeKind::IncompatiblePropertyForType,
                "Schema Definition Error: dfdl:representation='text' is not allowed for xs:hexBinary",
            ));
        }
        // Remaining simple types (`Byte`..`UnsignedLong`, `Integer`, `Decimal`, `Float`,
        // `Double`) are numeric and share `TextNumber`.
        _ => PhysicalCodecPlan::TextNumber {
            simple_type,
            encoding,
            rep: props.text_number_rep,
            // Fall back to decimal radix 10 if `text_standard_base` cannot fit in `u8`.
            base: u8::try_from(props.text_standard_base).unwrap_or(10),
            signed: effective_binary_signed(simple_type, props.decimal_signed),
            trim_kind,
        },
    };
    Ok(plan)
}

/// Computes static explicit length in bits when `lengthKind="explicit"` and `length` is a
/// constant in bits or bytes (returning `None` for expressions or `Characters` units).
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties for the element.
///
/// # Returns
///
/// `Some(bits)` when `length_kind == LengthKind::Explicit`, `length_prop` is not a dynamic
/// expression, `props.length` is `Some(len)`, and `length_units` is `Bits` or `Bytes` (without
/// `usize` multiplication overflow); otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthUnits`)
fn compute_static_explicit_bits(props: &ResolvedProperties) -> Option<usize> {
    // Only `lengthKind="explicit"` carries a static explicit length.
    if props.length_kind != LengthKind::Explicit {
        return None;
    }
    // Defer to runtime evaluation whenever `dfdl:length` is an expression `{ ... }`.
    if props
        .length_prop
        .as_ref()
        .is_some_and(DfdlProp::is_expression)
    {
        return None;
    }
    let len = props.length?;
    match props.length_units {
        LengthUnits::Bits => Some(len),
        // Guard byte-to-bit conversion against `usize` overflow on pathological schema lengths.
        LengthUnits::Bytes => len.checked_mul(8),
        // Binary explicit bit count cannot be derived from character units here.
        LengthUnits::Characters => None,
    }
}

/// Returns `true` when binary length is NOT purely static `Explicit` (constant) or `Implicit`.
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties for the binary element.
///
/// # Returns
///
/// `false` for `LengthKind::Implicit` and constant-length `LengthKind::Explicit`; `true` when
/// `Explicit` uses an expression or lacks a static `length`, or for `Prefixed`, `Delimited`,
/// `EndOfParent`, `Pattern`, and `Expression`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind`)
fn is_dynamic_binary_length(props: &ResolvedProperties) -> bool {
    match props.length_kind {
        // Implicit binary lengths come from the simple type's fixed width (8/16/32/64 bits).
        LengthKind::Implicit => false,
        // Explicit length is dynamic if `length` is an expression or was omitted/unresolved.
        LengthKind::Explicit => {
            props
                .length_prop
                .as_ref()
                .is_some_and(DfdlProp::is_expression)
                || props.length.is_none()
        }
        // Remaining length kinds always depend on runtime input framing or expressions.
        LengthKind::Prefixed
        | LengthKind::Delimited
        | LengthKind::EndOfParent
        | LengthKind::Pattern
        | LengthKind::Expression => true,
    }
}

/// Preserves dynamic status from `props.byte_order_prop`, binding directly to
/// `expr_plan.byte_order_expr` when dynamic or falling back to `props.byte_order` when static.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if `byte_order_prop` is an expression but
/// `expr_plan.byte_order_expr` is `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
fn resolve_byte_order_prop(
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<RuntimeValue<ByteOrder>> {
    if props.byte_order_prop.is_expression() {
        let Some(eid) = expr_plan.byte_order_expr else {
            return Err(DFDLError::internal_invariant_static("Internal SIR lowering error: dynamic byteOrder property missing TermExprPlan ExprId",
            ));
        };
        Ok(RuntimeValue::Dynamic(eid))
    } else {
        Ok(RuntimeValue::Static(props.byte_order))
    }
}

/// Preserves dynamic status from `props.encoding_prop`, binding directly to
/// `expr_plan.encoding_expr` when dynamic or falling back to `props.encoding` when static.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if `encoding_prop` is an expression but
/// `expr_plan.encoding_expr` is `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding`)
fn resolve_encoding_prop(
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<RuntimeValue<EncodingKind>> {
    if props.encoding_prop.is_expression() {
        let Some(eid) = expr_plan.encoding_expr else {
            return Err(DFDLError::internal_invariant_static("Internal SIR lowering error: dynamic encoding property missing TermExprPlan ExprId",
            ));
        };
        Ok(RuntimeValue::Dynamic(eid))
    } else {
        Ok(RuntimeValue::Static(props.encoding))
    }
}

/// Preserves dynamic status from `props.binary_float_rep_prop()`, binding directly to
/// `expr_plan.binary_float_rep_expr` when dynamic or falling back to `props.binary_float_rep()`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if `binary_float_rep_prop()` is an expression
/// but `expr_plan.binary_float_rep_expr` is `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
fn resolve_float_rep_prop(
    props: &ResolvedProperties,
    expr_plan: &TermExprPlan,
) -> DFDLResult<RuntimeValue<BinaryFloatRep>> {
    match props.binary_float_rep_prop() {
        Some(prop) if prop.is_expression() => {
            let Some(eid) = expr_plan.binary_float_rep_expr else {
                return Err(DFDLError::internal_invariant_static("Internal SIR lowering error: dynamic binaryFloatRep property missing TermExprPlan ExprId",
                ));
            };
            Ok(RuntimeValue::Dynamic(eid))
        }
        _ => Ok(RuntimeValue::Static(props.binary_float_rep())),
    }
}

/// Computes static bit length for fixed-length text strings (`Explicit` or equal min/max facets
/// under `Implicit`).
///
/// Returns `None` for non-string types, runtime-evaluated `encoding` or `length` expressions,
/// variable-width character encodings where character count does not map to a constant bit width,
/// or runtime-framed `lengthKind` values (`Prefixed`, `Delimited`, `EndOfParent`, `Pattern`,
/// `Expression`).
///
/// # Arguments
///
/// - `simple_type`: Schema simple type; any value other than `DfdlSimpleType::String` yields `None`.
/// - `props`: Resolved DFDL properties and XSD facets (`length`, `min_length`, `max_length`).
///
/// # Returns
///
/// `Some(bits)` in bits (`usize`) when a fixed bit width can be proven statically without
/// overflow via `checked_mul`; otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"`)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="implicit"` with XSD string length facets)
fn compute_fixed_text_bit_length(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
) -> Option<usize> {
    // Only `xs:string` has facet-based or fixed-character-width text string bit lengths.
    if simple_type != DfdlSimpleType::String {
        return None;
    }
    // Dynamic encoding prevents compile-time bit-width determination.
    if props.encoding_prop.is_expression() {
        return None;
    }
    match props.length_kind {
        LengthKind::Explicit => {
            // Dynamic `dfdl:length` expression cannot yield a static bit width.
            if props
                .length_prop
                .as_ref()
                .is_some_and(DfdlProp::is_expression)
            {
                return None;
            }
            let len = props.length?;
            match props.length_units {
                LengthUnits::Bits => Some(len),
                LengthUnits::Bytes => len.checked_mul(8),
                LengthUnits::Characters => {
                    // Use explicit/sub-byte char width if present; otherwise accept only fixed
                    // 8-bit single-byte encodings (excluding variable-width UTF-8).
                    if let Some(cb) = props
                        .encoding_char_bits
                        .or_else(|| props.encoding.char_bits())
                    {
                        len.checked_mul(cb)
                    } else if matches!(
                        props.encoding,
                        EncodingKind::Ascii
                            | EncodingKind::Iso8859_1
                            | EncodingKind::Cp1252
                            | EncodingKind::Iso8859_13
                            | EncodingKind::Ebcdic
                    ) {
                        len.checked_mul(8)
                    } else {
                        None
                    }
                }
            }
        }
        LengthKind::Implicit => {
            // Under `lengthKind="implicit"`, a string has a fixed length only when XSD `length`
            // is specified or `minLength == maxLength`.
            let facet_len = if let Some(l) = props.facets.length {
                Some(l)
            } else if let (Some(min_l), Some(max_l)) =
                (props.facets.min_length, props.facets.max_length)
            {
                (min_l == max_l).then_some(min_l)
            } else {
                None
            }?;
            match props.length_units {
                LengthUnits::Bits => Some(facet_len),
                LengthUnits::Bytes => facet_len.checked_mul(8),
                LengthUnits::Characters => {
                    // Variable-width UTF-8 under `lengthUnits="characters"` has no fixed bit length.
                    if let Some(cb) = props
                        .encoding_char_bits
                        .or_else(|| props.encoding.char_bits())
                    {
                        facet_len.checked_mul(cb)
                    } else if matches!(
                        props.encoding,
                        EncodingKind::Ascii
                            | EncodingKind::Iso8859_1
                            | EncodingKind::Cp1252
                            | EncodingKind::Iso8859_13
                            | EncodingKind::Ebcdic
                    ) {
                        facet_len.checked_mul(8)
                    } else if matches!(props.encoding, EncodingKind::Ucs2Be | EncodingKind::Ucs2Le)
                    {
                        facet_len.checked_mul(16)
                    } else if matches!(
                        props.encoding,
                        EncodingKind::Utf32Be | EncodingKind::Utf32Le
                    ) {
                        facet_len.checked_mul(32)
                    } else {
                        None
                    }
                }
            }
        }
        // Variable, delimited, and expression-based lengths have no static bit width.
        LengthKind::Prefixed
        | LengthKind::Delimited
        | LengthKind::EndOfParent
        | LengthKind::Pattern
        | LengthKind::Expression => None,
    }
}
