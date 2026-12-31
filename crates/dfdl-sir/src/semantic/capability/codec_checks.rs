//! Simple-type physical codec capability checks across text, binary, and calendar representations.


use crate::types::{
    BinaryBooleanRep, BinaryFloatRep,
    Representation,
};
use dfdl_core::encoding::EncodingKind;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_infoset::DfdlSimpleType;

use super::super::codec::PhysicalCodecPlan;
use super::super::expr_plan::RuntimeValue;
use super::super::framing::FramingPlan;
use super::super::lowering::SemanticTerm;

use super::types::*;
use super::walker::WalkState;

/// Validates a simple element's lowered [`PhysicalCodecPlan`] against the active
/// [`BackendProfile`].
///
/// Checks codec-specific invariants such as static length/byte-order, JIT MSB-first bit order,
/// integer and boolean `[1..=64]` bit-width limits, IEEE-754 float representation, byte-aligned
/// fixed-length hex/text strings, and validator-only `dfdlx:repType` wire delegation.
///
/// # Edge Cases & Codec Guarantees
///
/// - `BinaryStandardInt`: defaults implicit bit widths from the XSD integer type (`8`/`16`/`32`/`64`)
///   and rejects `0`-bit or `> 64`-bit fields.
/// - `BinaryFloat`: rejects non-IEEE representations and rejects JIT fields with `alignment_bits > 8`.
/// - `BinaryBoolean`: defaults implicit bit width to `32` and requires `1..=64` bits.
/// - `TextString`: allows `EncodingKind::Utf8` (with fixed byte length) only on JIT; restricts
///   `PortableBinaryValidator` to `EncodingKind::Ascii`.
/// - `RepType`: unwraps `rep_simple_type` (falling back to `simple_type`) and recursively checks
///   the underlying binary `wire_plan`.
///
/// # Arguments
///
/// * `term` - Lowered simple element [`SemanticTerm`].
/// * `simple_type` - Logical [`DfdlSimpleType`] of the element (or effective wire type when
///   recursing from `PhysicalCodecPlan::RepType`).
/// * `framing` - Resolved [`FramingPlan`] for `term`.
/// * `codec` - Lowered [`PhysicalCodecPlan`] under inspection.
/// * `state` - Shared mutable traversal state receiving diagnostics on failure.
///
/// # Returns
///
/// `true` if `codec` is supported on `state.profile`; `false` after pushing a
/// [`CapabilityDiagnostic`] (or implicitly returning `false` on mismatched float/boolean edge
/// conditions).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Simple Types)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Integer)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Float)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary HexBinary)
pub(super) fn check_simple_codec(
    term: &SemanticTerm,
    simple_type: DfdlSimpleType,
    framing: &FramingPlan,
    codec: &PhysicalCodecPlan,
    state: &mut WalkState<'_>,
) -> bool {
    let label = term.name.local_name.as_str();
    let is_jit = state.is_jit();

    match codec {
        // Standard fixed-width binary integer types (`xs:byte`..`xs:unsignedLong`, 1..=64 bits).
        PhysicalCodecPlan::BinaryStandardInt {
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            // Reject runtime expressions on integer length or endianness.
            if *dynamic_length || !byte_order.is_static() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::DynamicPropertyOrExpression("length/byteOrder"),
                );
                return false;
            }
            // DFDL §11.4: bigEndian + leastSignificantBitFirst is invalid for binary integers.
            if matches!(byte_order, RuntimeValue::Static(ByteOrder::BigEndian))
                && *bit_order == BitOrder::LeastSignificantBitFirst
            {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // JIT only supports big-endian bit numbering inside sub-byte/word fields.
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // Map standard XSD integer types to their implicit DFDL 1.0 bit widths (8/16/32/64).
            let default_bits = match simple_type {
                DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 8,
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
                // Non-standard integer subtypes (e.g., `xs:integer` / `xs:nonNegativeInteger`)
                // belong to `BinaryDecimalOrBigInt` and are unsupported here.
                _ => {
                    state.push_reason(
                        term.id,
                        label,
                        UnsupportedReason::UnsupportedSimpleType(simple_type),
                    );
                    return false;
                }
            };
            // Verify explicit/implicit bit width fits within the declared XSD integer type (`1..=default_bits`),
            // and honor `disallow_signed_integer_length_1bit` identically to `ParserEngine` (`AUD-02`).
            let bits = explicit_bits.unwrap_or(default_bits);
            let is_signed = matches!(
                simple_type,
                DfdlSimpleType::Byte
                    | DfdlSimpleType::Short
                    | DfdlSimpleType::Int
                    | DfdlSimpleType::Long
            );
            if bits == 0
                || bits > default_bits
                || (is_signed && bits == 1 && state.schema.disallow_signed_integer_length_1bit())
            {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(simple_type),
                );
                return false;
            }
            true
        }
        // IEEE-754 single (`xs:float`, 32-bit) and double (`xs:double`, 64-bit) binary floats.
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            float_rep,
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            // Only static IEEE-754 binary floats with static byte order are supported.
            if !matches!(float_rep, RuntimeValue::Static(BinaryFloatRep::Ieee))
                || *dynamic_length
                || !byte_order.is_static()
            {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(simple_type),
                );
                return false;
            }
            // Require exact IEEE bit width (32 for `xs:float`, 64 for `xs:double`) (`AUD-H04`).
            let req_bits = if *is_double { 64 } else { 32 };
            if explicit_bits.is_some_and(|b| b != req_bits) {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(simple_type),
                );
                return false;
            }
            // DFDL §11.4: bigEndian + leastSignificantBitFirst is invalid for binary floats.
            if matches!(byte_order, RuntimeValue::Static(ByteOrder::BigEndian))
                && *bit_order == BitOrder::LeastSignificantBitFirst
            {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // JIT requires MSB-first bit ordering for floating-point bit extraction.
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // JIT rejects multi-byte alignment constraints on binary float fields.
            if framing.alignment_bits > 8 && is_jit {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            // Confirm logical XSD type is strictly `Float` or `Double`.
            if !matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double) {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(simple_type),
                );
                return false;
            }
            true
        }
        // Fixed-width binary boolean representation (`dfdl:binaryBooleanTrueRep`/`FalseRep`).
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            // Binary booleans require static length and byte order, plus MSB-first on JIT.
            if *dynamic_length || !byte_order.is_static() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::DynamicPropertyOrExpression("length/byteOrder"),
                );
                return false;
            }
            // DFDL §11.4: bigEndian + leastSignificantBitFirst is invalid for binary booleans.
            if matches!(byte_order, RuntimeValue::Static(ByteOrder::BigEndian))
                && *bit_order == BitOrder::LeastSignificantBitFirst
            {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // JIT decodes `val != 0` and encodes `true` as all-1s (`!0 & mask`); require
            // explicit `falseRep=0` with empty/unspecified `trueRep` for exact §13.10 parity (`JIT-3`).
            if is_jit
                && (!matches!(false_rep, BinaryBooleanRep::Value(0))
                    || matches!(true_rep, BinaryBooleanRep::Value(_)))
            {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(simple_type),
                );
                return false;
            }
            // Default boolean width is 32 bits when implicit; DFDL §13.10 permits `[1..=32]` bit widths.
            let bits = explicit_bits.unwrap_or(32);
            if bits == 0 || bits > 32 {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(simple_type),
                );
                return false;
            }
            true
        }
        // Fixed-length binary `xs:hexBinary` byte slice.
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            // Binary hexBinary must have a statically known, whole-byte explicit bit length.
            if *dynamic_length || explicit_bits.is_none() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                );
                return false;
            }
            // Reject sub-byte hex fields because restricted profiles store hex bytes directly.
            if explicit_bits.is_some_and(|b| !b.is_multiple_of(8)) {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            true
        }
        // Fixed-byte plain text string (`xs:string` without padding, trimming, or truncation).
        PhysicalCodecPlan::TextString {
            encoding,
            fixed_bit_length,
            is_plain_raw_text,
            string_as_xml,
            ..
        } => {
            // Text strings are restricted to plain raw text (no trim/pad/truncation/XML)
            // with static encoding and a fixed whole-byte bit length.
            if !*is_plain_raw_text
                || *string_as_xml
                || !encoding.is_static()
                || fixed_bit_length.is_none()
            {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // JIT copies raw string bytes without decoding/U+FFFD replacement, so only byte-transparent
            // `ISO-8859-1` guarantees exact semantic parity (under both `"error"` and `"replace"`, since
            // every byte `0x00..=0xFF` is valid in ISO-8859-1) (`AUD-H04`).
            if is_jit && !matches!(encoding, RuntimeValue::Static(EncodingKind::Iso8859_1)) {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // PortableBinaryValidator only handles ASCII fixed strings (JIT also allows UTF-8 bytes).
            if !is_jit && !matches!(encoding, RuntimeValue::Static(EncodingKind::Ascii)) {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // Require byte-aligned fixed string bit lengths (`% 8 == 0`).
            if fixed_bit_length.is_some_and(|b| !b.is_multiple_of(8)) {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            true
        }
        // `dfdlx:repType` enumeration/mapping backed by a physical wire codec.
        PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        } => {
            // `dfdlx:repType` is supported only on the portable validator over binary wire codecs.
            if is_jit {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedStatement("repType"),
                );
                return false;
            }
            // Reject text-represented `repType` wrappers and non-integer wire codecs (`AUD-H04`).
            if framing.representation != Representation::Binary
                || !matches!(
                    wire_plan.as_ref(),
                    PhysicalCodecPlan::BinaryStandardInt { .. }
                )
            {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // Recursively verify the underlying wire codec using `rep_simple_type` when present.
            let wire_st = rep_simple_type.unwrap_or(simple_type);
            check_simple_codec(term, wire_st, framing, wire_plan, state)
        }
        // All remaining binary packed/BCD/calendar/string and formatted text codecs require the
        // full interpreter:
        // - `BinaryDecimalOrBigInt` / `BinaryPacked` / `BinaryBcd`: arbitrary-precision or zoned/packed arithmetic.
        // - `BinaryCalendar` / `TextCalendar`: calendar pattern formatting and timezone normalization.
        // - `BinaryString`: length-prefixed or non-raw binary string framing.
        // - `TextNumber` / `TextBoolean` / `TextHexBinary`: lexical parsing, number patterns, and text booleans.
        PhysicalCodecPlan::BinaryDecimalOrBigInt { .. }
        | PhysicalCodecPlan::BinaryPacked { .. }
        | PhysicalCodecPlan::BinaryBcd { .. }
        | PhysicalCodecPlan::BinaryCalendar { .. }
        | PhysicalCodecPlan::BinaryString { .. }
        | PhysicalCodecPlan::TextNumber { .. }
        | PhysicalCodecPlan::TextBoolean { .. }
        | PhysicalCodecPlan::TextCalendar { .. }
        | PhysicalCodecPlan::TextHexBinary { .. } => {
            state.push_reason(
                term.id,
                label,
                UnsupportedReason::UnsupportedSimpleType(simple_type),
            );
            false
        }
    }
}

