//! Pure DFDL Table 14 implicit alignment calculation helpers.
//!
//! Extracted from `builder::mod` so schema graph construction stays decoupled from DFDL
//! representation-to-bit alignment rules.

use crate::ir::TermKind;

/// Computes DFDL Table 14 implicit alignment in bits for a [`crate::ir::CompiledType`].
///
/// Summarizes the mandatory alignment rules by representation and simple type:
/// - Complex types and model groups have 1-bit implicit alignment (complex elements later
///   inherit their model group's resolved alignment in `SchemaBuilder::build` Pass 2).
/// - `xs:string` and any text-represented non-`xs:hexBinary` simple type align to the
///   encoding's mandatory text alignment (`encoding_mandatory_alignment_bits`).
/// - `xs:hexBinary`, `xs:byte`, `xs:unsignedByte`, `xs:decimal`, `xs:integer`,
///   `xs:nonNegativeInteger`, and BCD/packed binary numbers/calendars align to 8 bits (1 byte).
/// - Binary `xs:short`/`xs:unsignedShort` align to 16 bits; binary `xs:int`/`xs:unsignedInt`,
///   `xs:float`, `xs:boolean`, and `binarySeconds` calendars align to 32 bits; binary
///   `xs:long`/`xs:unsignedLong`, `xs:double`, and `binaryMilliseconds` calendars align to 64 bits.
///
/// # DFDL Table 14 Mapping
///
/// | Type / Representation | Implicit Alignment (Bits) |
/// |---|---|
/// | `Complex(_)` | `1` (overridden in Pass 2 by model group alignment) |
/// | `xs:string` (any rep) or `Text` rep (non-`xs:hexBinary`) | `encoding_mandatory_alignment_bits(encoding)` |
/// | `xs:hexBinary` (note: exempt from text MTA) | `8` |
/// | `xs:byte`, `xs:unsignedByte`, `xs:decimal`, `xs:integer`, `xs:nonNegativeInteger` | `8` |
/// | `xs:short`, `xs:unsignedShort` | `16` (`Binary`) / `8` (BCD / Packed) |
/// | `xs:int`, `xs:unsignedInt` | `32` (`Binary`) / `8` (BCD / Packed) |
/// | `xs:long`, `xs:unsignedLong` | `64` (`Binary`) / `8` (BCD / Packed) |
/// | `xs:boolean`, `xs:float` | `32` |
/// | `xs:double` | `64` |
/// | `xs:date`, `xs:time`, `xs:dateTime` | `32` (`BinarySeconds`) / `64` (`BinaryMilliseconds`) / `8` (Packed / BCD) |
///
/// # Arguments
///
/// - `compiled_type`: Type descriptor (simple or complex) of the element.
/// - `props`: Resolved properties providing `encoding`, `representation`, `binary_number_rep`,
///   and `binary_calendar_rep()`.
///
/// # Returns
///
/// Implicit alignment in bits (`>= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & Table 14)
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`binaryCalendarRep`)
#[must_use]
pub fn compute_type_implicit_alignment_bits(
    compiled_type: &crate::ir::CompiledType,
    props: &crate::ir::ResolvedProperties,
) -> usize {
    use crate::ir::{BinaryCalendarRep, BinaryNumberRep, CompiledType, Representation};
    use dfdl_infoset::DfdlSimpleType;

    // Mandatory text alignment (MTA) in bits for the resolved character encoding.
    // Lazy helper so non-text binary paths skip encoding mandatory alignment lookups.
    let mta_bits = || dfdl_core::encoding::encoding_mandatory_alignment_bits(props.encoding);
    match compiled_type {
        // Complex types have 1-bit base alignment; enclosing element or child framing adjusts alignment.
        CompiledType::Complex(_) => 1,
        CompiledType::Simple(st) => {
            // Strings always require encoding mandatory text alignment regardless of `representation`,
            // because string data is always character-decoded per DFDL Table 14.
            if *st == DfdlSimpleType::String {
                return mta_bits();
            }
            // Text-represented simple types (except `xs:hexBinary`, which stays byte-aligned even in text)
            // align to the encoding's mandatory text alignment (e.g., 8 bits UTF-8, 16 bits UTF-16).
            if *st != DfdlSimpleType::HexBinary && props.representation == Representation::Text {
                return mta_bits();
            }
            match st {
                // Unreachable due to early return above, retained for exhaustive match completeness.
                DfdlSimpleType::String => mta_bits(),
                // Binary `xs:boolean` occupies a 32-bit aligned word per DFDL Table 14.
                DfdlSimpleType::Boolean => 32,
                // Binary `xs:hexBinary`, 8-bit integers, and arbitrary-precision decimal/integer types align to bytes.
                DfdlSimpleType::HexBinary
                | DfdlSimpleType::Byte
                | DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger => 8,
                // 16-bit integer types align to 16 bits in binary rep, or 8 bits in BCD/packed rep
                // because packed/BCD digits occupy byte/nibble sequences without 2-byte word alignment.
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        16
                    } else {
                        8
                    }
                }
                // 32-bit integer types align to 32 bits in binary rep, or 8 bits in BCD/packed rep.
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        32
                    } else {
                        8
                    }
                }
                // 64-bit integer types align to 64 bits in binary rep, or 8 bits in BCD/packed rep.
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        64
                    } else {
                        8
                    }
                }
                // IEEE 754 single- and double-precision floats align to 32 and 64 bits respectively
                // (regardless of IEEE vs IBM hexadecimal float byte ordering).
                DfdlSimpleType::Float => 32,
                DfdlSimpleType::Double => 64,
                // Binary calendars align to 32 bits (epoch seconds), 64 bits (epoch ms), or 8 bits (packed/BCD).
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                    match props.binary_calendar_rep() {
                        // Unsigned/signed 32-bit seconds-since-epoch timestamp.
                        BinaryCalendarRep::BinarySeconds => 32,
                        // 64-bit milliseconds-since-epoch timestamp.
                        BinaryCalendarRep::BinaryMilliseconds => 64,
                        // Packed/BCD calendar digit formats are byte-oriented (`8` bits).
                        BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed => 8,
                    }
                }
            }
        }
    }
}

/// Computes DFDL Table 14 implicit alignment for `compiled_type` converted to `props.alignment_units`.
///
/// Converts the bit-level result of `compute_type_implicit_alignment_bits` into bytes
/// (rounding up via `div_ceil(8).max(1)`) when `props.alignment_units == AlignmentUnits::Bytes`.
///
/// # Arguments
///
/// - `compiled_type`: Element type descriptor.
/// - `props`: Resolved properties specifying representation, encoding, and `alignment_units`.
///
/// # Returns
///
/// Implicit alignment expressed in `props.alignment_units` (`>= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & `alignmentUnits`)
#[must_use]
pub fn compute_type_implicit_alignment(
    compiled_type: &crate::ir::CompiledType,
    props: &crate::ir::ResolvedProperties,
) -> usize {
    // First determine raw bit-level implicit alignment (e.g., 1, 8, 16, 32, or 64 bits).
    let bits = compute_type_implicit_alignment_bits(compiled_type, props);
    match props.alignment_units {
        // Keep exact bit count when schema specifies `alignmentUnits="bits"`.
        crate::ir::AlignmentUnits::Bits => bits,
        // Convert bit alignment to whole bytes, rounding partial bytes (e.g. 1 bit) up to 1 byte.
        crate::ir::AlignmentUnits::Bytes => bits.div_ceil(8).max(1),
    }
}

/// Applies resolved DFDL Table 14 implicit alignment bits to `props` before interning.
///
/// Stores the exact bit count in `props.ext_mut().implicit_alignment_bits` and updates
/// `props.alignment` in `props.alignment_units` (bits or ceiling-divided bytes, minimum `1`).
///
/// # Why Store Both Fields?
///
/// Retaining `implicit_alignment_bits` in extended properties lets SIR `FramingPlan` distinguish
/// bit-granular encoding alignment (e.g., 1-bit complex/group baseline) even when the user
/// configured `alignmentUnits="bytes"`, which rounds `props.alignment` up to whole bytes.
///
/// # Arguments
///
/// - `props`: Mutable `ResolvedProperties` record to update in place.
/// - `implicit_bits`: Resolved implicit alignment in bits (`>= 1`).
///
/// # Side Effects
///
/// Allocates `props.ext` lazily via `props.ext_mut()` if it was `None`.
pub(super) fn apply_implicit_alignment_bits(
    props: &mut crate::ir::ResolvedProperties,
    implicit_bits: usize,
) {
    // Record exact bit-level implicit alignment in ExtendedProperties for downstream planners.
    props.ext_mut().implicit_alignment_bits = implicit_bits;
    // Update `props.alignment` in the configured alignmentUnits, clamping byte alignment to >= 1.
    props.alignment = match props.alignment_units {
        crate::ir::AlignmentUnits::Bits => implicit_bits,
        crate::ir::AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
    };
}

/// Computes DFDL Table 14 implicit alignment bits for a compiled term.
///
/// Sequences, choices, and group references default to `1`-bit alignment; elements delegate to
/// `compute_type_implicit_alignment_bits`.
///
/// # Arguments
///
/// - `kind`: Term kind (`Sequence`, `Choice`, `GroupRef`, or `Element`).
/// - `props`: Resolved properties for the term.
///
/// # Returns
///
/// Implicit alignment in bits (`>= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Table 14)
#[must_use]
pub fn compute_term_implicit_alignment_bits(
    kind: &TermKind,
    props: &crate::ir::ResolvedProperties,
) -> usize {
    match kind {
        // Model groups and references have no intrinsic scalar byte/word alignment requirement (`1` bit).
        TermKind::Sequence(_) | TermKind::Choice(_) | TermKind::GroupRef(_) => 1,
        // Elements derive implicit alignment from their simple/complex type and representation.
        TermKind::Element(elem) => compute_type_implicit_alignment_bits(&elem.type_ir, props),
    }
}
