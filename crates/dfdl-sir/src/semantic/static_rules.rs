//! Shared pure static DFDL validation rules moved down from `dfdl-kernel` (`P5`).
//!
//! Hosting these rules in `dfdl-sir` allows `dfdl-hir` lowering to evaluate purely static
//! Schema Definition Errors (SDEs) once at compile time and record them lazily in
//! `SemanticColdTables::term_deferred_sdes`, while `dfdl-kernel` re-exports the exact same
//! functions for dynamic runtime checks. Zero additional crate dependencies are introduced.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3.1 / §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Binary length rules)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Zoned decimal encoding rules)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary number bit-width rules)
//! - [DFDL 1.0 §13.11.2 / §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar framing)

extern crate alloc;

use crate::semantic::CalendarPlan;
use crate::types::{
    BinaryCalendarRep, BinaryNumberRep, LengthKind, LengthUnits, TextZonedSignStyle,
};
use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_infoset::DfdlSimpleType;

/// Execution direction scope to which a lazily evaluated compile-time SDE applies (`P5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeferredSdeScope {
    /// Applies to both parsing and unparsing.
    Both,
    /// Applies only during parsing.
    ParseOnly,
    /// Applies only during unparsing.
    UnparseOnly,
}

impl DeferredSdeScope {
    /// Returns `true` when this deferred SDE must trigger for the given direction.
    #[inline]
    #[must_use]
    pub const fn matches(self, is_parsing: bool) -> bool {
        match self {
            Self::Both => true,
            Self::ParseOnly => is_parsing,
            Self::UnparseOnly => !is_parsing,
        }
    }
}

/// Parameters passed to [`validate_binary_length_constraints_core`] from lowering, parser, or unparser.
#[derive(Debug, Clone, Copy)]
pub struct BinaryLengthConstraintInput<'a> {
    /// Resolved XSD simple type, if known statically.
    pub simple_type: Option<DfdlSimpleType>,
    /// `true` when the element is `xs:string` (or untyped string).
    pub is_string_type: bool,
    /// `true` when the element is `xs:hexBinary` (either by schema type or runtime value).
    pub is_hex_binary: bool,
    /// `true` when the element represents a binary integer or decimal value.
    pub is_binary_num: bool,
    /// `true` when the element represents a binary float, double, or boolean.
    pub is_float_or_bool: bool,
    /// Effective `dfdl:lengthKind` (after any unparse `MeasureStrip` override).
    pub eff_len_kind: LengthKind,
    /// Declared `dfdl:lengthUnits`.
    pub length_units: LengthUnits,
    /// Active `dfdl:binaryNumberRep`.
    pub binary_number_rep: BinaryNumberRep,
    /// Resolved explicit/prefixed bit length, if bounded.
    pub requested_bits_opt: Option<usize>,
    /// Effective signedness for arbitrary-width `xs:decimal`/`xs:integer` (or runtime value).
    pub eff_signed: bool,
    /// `true` when 1-bit signed binary integers are disallowed by tunable.
    pub disallow_signed_1bit: bool,
    /// Error kind (`SchemaDefinition` for static lengths, `Parse`/`Unparse` for runtime lengths).
    pub rt_len_err_kind: DFDLErrorKind,
    /// Diagnostic prefix matching `rt_len_err_kind`.
    pub rt_len_prefix: &'a str,
}

/// Validates shared DFDL 1.0 §12.3.1 / §12.3.5 / §13.7.1 binary length and representation
/// constraints symmetrically across lowering, parser, and unparser.
pub fn validate_binary_length_constraints_core(
    input: &BinaryLengthConstraintInput<'_>,
) -> DFDLResult<()> {
    // Rule 1: `lengthUnits="characters"` is forbidden for non-string binary types under explicit/prefixed length.
    if !input.is_string_type
        && input.length_units == LengthUnits::Characters
        && matches!(
            input.eff_len_kind,
            LengthKind::Explicit | LengthKind::Prefixed
        )
    {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed with non-string binary representation",
        ));
    }
    // Rule 2: `lengthKind="pattern"` only applies to `xs:string` or `xs:hexBinary`.
    if input.eff_len_kind == LengthKind::Pattern && !input.is_string_type && !input.is_hex_binary {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::IncompatiblePropertyForType,
            "Schema Definition Error: lengthKind=\"pattern\" is not allowed for non-string/hexBinary binary representation",
        ));
    }
    // Rule 3: `delimited` and `endOfParent` are disallowed for binary floats, booleans, and standard binary numbers.
    if matches!(
        input.eff_len_kind,
        LengthKind::Delimited | LengthKind::EndOfParent
    ) && (input.is_float_or_bool
        || (input.is_binary_num && input.binary_number_rep == BinaryNumberRep::Binary))
    {
        let lk_name = match input.eff_len_kind {
            LengthKind::Delimited => "delimited",
            _ => "endOfParent",
        };
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::IncompatiblePropertyForType,
            &alloc::format!(
                "Schema Definition Error: lengthKind=\"{}\" is not allowed for binary number/float/boolean",
                lk_name
            ),
        ));
    }
    // Rule 4a: Bit-width bounds for two's-complement / unsigned `binaryNumberRep="binary"` numbers.
    if input.binary_number_rep == BinaryNumberRep::Binary {
        if let Some(bits) = input.requested_bits_opt {
            if input.is_binary_num {
                let err_class = match input.rt_len_err_kind {
                    DFDLErrorKind::Unparse => {
                        dfdl_types::ErrorClass::default_for(DFDLErrorKind::Unparse)
                    }
                    other => dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                        .project_to_kind(other),
                };
                if !input.eff_signed && bits == 0 {
                    let msg = alloc::format!(
                        "{}: unsigned binary number: minimum length is 1 bit(s), but {} out of range",
                        input.rt_len_prefix, bits
                    );
                    return Err(DFDLError::from_class(err_class, &msg));
                }
                if input.eff_signed && bits < 2 && (bits == 0 || input.disallow_signed_1bit) {
                    let msg = alloc::format!(
                        "{}: signed binary number: minimum length is 2 bit(s), but {} out of range",
                        input.rt_len_prefix,
                        bits
                    );
                    return Err(DFDLError::from_class(err_class, &msg));
                }
                let (min_bits, max_bits) = match input.simple_type {
                    Some(DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte) => (1, 8),
                    Some(DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort) => (1, 16),
                    Some(DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt) => (1, 32),
                    Some(DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong) => (1, 64),
                    _ => (0, 0),
                };
                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                    let msg = alloc::format!(
                        "{}: Length in bits {} out of range. Expected between {} and {} for {:?}",
                        input.rt_len_prefix,
                        bits,
                        min_bits,
                        max_bits,
                        input.simple_type.unwrap_or(DfdlSimpleType::Long)
                    );
                    return Err(DFDLError::from_class(err_class, &msg));
                }
            }
        }
    }
    // Rule 4b: Binary `xs:boolean` must have bit length in `1..=32` (DFDL 1.0 §13.10).
    if input.simple_type == Some(DfdlSimpleType::Boolean) {
        if let Some(bits) = input.requested_bits_opt {
            if bits == 0 || bits > 32 {
                return Err(DFDLError::from_class(
                    dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                        .project_to_kind(input.rt_len_err_kind),
                    &alloc::format!(
                        "{}: binary xs:boolean length in bits must be 1..=32, got {}",
                        input.rt_len_prefix,
                        bits
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Input parameters for [`validate_binary_calendar_framing`].
#[derive(Debug, Clone, Copy)]
pub struct BinaryCalendarFramingInput<'a> {
    /// Lowered calendar plan attached to the element, if any.
    pub cal_opt: Option<&'a CalendarPlan>,
    /// Effective `dfdl:binaryCalendarRep`.
    pub cal_rep: BinaryCalendarRep,
    /// Optional XSD simple type (`xs:dateTime`, `xs:date`, `xs:time`).
    pub simple_type: Option<DfdlSimpleType>,
    /// Effective `dfdl:lengthKind` (after any unparse `MeasureStrip` override).
    pub eff_len_kind: LengthKind,
    /// Declared `dfdl:lengthUnits`.
    pub length_units: LengthUnits,
    /// Effective `dfdl:lengthUnits` (`Bits` for `endOfParent`, else `length_units`).
    pub eff_units: LengthUnits,
    /// Resolved explicit/prefixed length in `eff_units`, if bounded.
    pub explicit_len_opt: Option<usize>,
    /// Error kind (`SchemaDefinition` for static lengths, `Parse`/`Unparse` for runtime lengths).
    pub rt_len_err_kind: DFDLErrorKind,
    /// Diagnostic message prefix matching `rt_len_err_kind`.
    pub rt_len_prefix: &'a str,
}

/// Validates binary calendar framing rules symmetrically across lowering, parser, and unparser.
///
/// For `BinaryCalendarRep::Packed | Bcd | Ibm4690Packed`, validates explicit pattern/length
/// requirements and nibble-aligned bit widths, returning `Ok(Some(requested_nibbles))` when an
/// explicit/prefixed length is present. For `BinarySeconds | BinaryMilliseconds`, verifies
/// `xs:dateTime`-only, forbidden `lengthKind`, and exact 32/64-bit width.
pub fn validate_binary_calendar_framing(
    input: &BinaryCalendarFramingInput<'_>,
) -> DFDLResult<Option<usize>> {
    let BinaryCalendarFramingInput {
        cal_opt,
        cal_rep,
        simple_type,
        eff_len_kind,
        length_units,
        eff_units,
        explicit_len_opt,
        rt_len_err_kind,
        rt_len_prefix,
    } = *input;
    if length_units == LengthUnits::Characters
        && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Prefixed)
    {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::InvalidCalendarConfig,
            "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed for binary calendar",
        ));
    }
    if eff_len_kind == LengthKind::Pattern {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::InvalidCalendarConfig,
            "Schema Definition Error: lengthKind=\"pattern\" is not allowed for binary calendar",
        ));
    }

    match cal_rep {
        BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds => {
            if let Some(st) = simple_type {
                if st != DfdlSimpleType::DateTime {
                    return Err(DFDLError::sde(
                        dfdl_types::SdeKind::InvalidCalendarConfig,
                        &alloc::format!(
                            "Schema Definition Error: {:?} is only allowed for xs:dateTime, not {}",
                            cal_rep,
                            st.xsd_name()
                        ),
                    ));
                }
            }
            if matches!(
                eff_len_kind,
                LengthKind::Delimited | LengthKind::EndOfParent
            ) {
                let lk_name = match eff_len_kind {
                    LengthKind::Delimited => "delimited",
                    _ => "endOfParent",
                };
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"{}\" is not allowed with binaryCalendarRep=\"{}\"",
                        lk_name,
                        if cal_rep == BinaryCalendarRep::BinarySeconds {
                            "binarySeconds"
                        } else {
                            "binaryMilliseconds"
                        }
                    ),
                ));
            }
            if let Some(l) = explicit_len_opt {
                let bits = match length_units {
                    LengthUnits::Bits => l,
                    _ => l.saturating_mul(8),
                };
                let expected_bits = if cal_rep == BinaryCalendarRep::BinarySeconds {
                    32
                } else {
                    64
                };
                if bits != expected_bits {
                    return Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                            .project_to_kind(rt_len_err_kind),
                        &alloc::format!(
                            "{}: {:?} requires exact length of {} bits, got {} bits",
                            rt_len_prefix,
                            cal_rep,
                            expected_bits,
                            bits
                        ),
                    ));
                }
            }
            Ok(None)
        }
        BinaryCalendarRep::Packed | BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed => {
            if !cal_opt.is_some_and(|c| c.pattern_kind_explicit) {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                    &alloc::format!(
                        "Schema Definition Error: calendarPatternKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
            if eff_len_kind == LengthKind::Implicit && explicit_len_opt.is_none() {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
            let Some(len) = explicit_len_opt else {
                return Ok(None);
            };
            if len == 0 {
                return Err(DFDLError::from_class(
                    dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue)
                        .project_to_kind(rt_len_err_kind),
                    &alloc::format!(
                        "{}: packed/BCD calendar explicit length must be non-zero",
                        rt_len_prefix
                    ),
                ));
            }
            match eff_units {
                LengthUnits::Bits => {
                    if cal_rep == BinaryCalendarRep::Packed && len < 8 {
                        return Err(DFDLError::from_class(
                            dfdl_types::ErrorClass::Parse(
                                dfdl_types::ParseKind::InvalidCalendarValue,
                            )
                            .project_to_kind(rt_len_err_kind),
                            &alloc::format!(
                                "{}: Packed binary calendar length ({} bits) must be at least 8 bits",
                                rt_len_prefix, len
                            ),
                        ));
                    }
                    if !len.is_multiple_of(4) {
                        return Err(DFDLError::from_class(
                            dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                                .project_to_kind(rt_len_err_kind),
                            &alloc::format!(
                                "{}: The given length ({} bits) must be a multiple of 4 when using packed binary formats",
                                rt_len_prefix, len
                            ),
                        ));
                    }
                    Ok(Some(len / 4))
                }
                _ => Ok(Some(len.saturating_mul(2))),
            }
        }
    }
}

/// Validates compatibility between `enc` and `style` for `dfdl:textNumberRep="zoned"` (§13.6.2).
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `enc` is sub-byte, UTF-16/UTF-32, UCS-2,
/// or incompatible with `AsciiTandemModified`.
pub fn validate_zoned_encoding(enc: &EncodingKind, style: TextZonedSignStyle) -> DFDLResult<()> {
    if enc.is_sub_byte()
        || enc.is_utf16()
        || enc.is_utf32()
        || matches!(enc, EncodingKind::Ucs2Be | EncodingKind::Ucs2Le)
    {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidZonedConfig,
            &alloc::format!(
                "Schema Definition Error: dfdl:encoding='{}' is not supported for textNumberRep='zoned'",
                enc
            ),
        ));
    }
    if *enc != EncodingKind::Ebcdic
        && style == TextZonedSignStyle::AsciiTandemModified
        && matches!(
            enc,
            EncodingKind::Utf8 | EncodingKind::Ascii | EncodingKind::Cp1252
        )
    {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidZonedConfig,
            &alloc::format!(
                "Schema Definition Error: textZonedSignStyle='asciiTandemModified' requires ISO-8859-1 compatible encoding, found '{}'",
                enc
            ),
        ));
    }
    Ok(())
}
