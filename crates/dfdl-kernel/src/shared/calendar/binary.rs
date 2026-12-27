//! Direction-agnostic binary calendar framing and length constraints shared by parser and unparser.
//!
//! # Normative References
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 formats)

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_sir::semantic::CalendarPlan;
use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits};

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

/// Validates binary calendar framing rules symmetrically for parse and unparse.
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_binary_calendar_framing_rules() {
        let base = BinaryCalendarFramingInput {
            cal_opt: None,
            cal_rep: BinaryCalendarRep::BinarySeconds,
            simple_type: Some(DfdlSimpleType::Date),
            eff_len_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            eff_units: LengthUnits::Bytes,
            explicit_len_opt: None,
            rt_len_err_kind: DFDLErrorKind::SchemaDefinition,
            rt_len_prefix: "Schema Definition Error",
        };
        // BinarySeconds rejects xs:date and non-32-bit widths.
        assert!(validate_binary_calendar_framing(&base).is_err());
        assert!(
            validate_binary_calendar_framing(&BinaryCalendarFramingInput {
                simple_type: Some(DfdlSimpleType::DateTime),
                eff_len_kind: LengthKind::Explicit,
                explicit_len_opt: Some(8),
                ..base
            })
            .is_err()
        );
        assert_eq!(
            validate_binary_calendar_framing(&BinaryCalendarFramingInput {
                cal_rep: BinaryCalendarRep::BinaryMilliseconds,
                simple_type: Some(DfdlSimpleType::DateTime),
                eff_len_kind: LengthKind::Explicit,
                explicit_len_opt: Some(8),
                ..base
            })
            .unwrap(),
            None
        );

        // Packed calendar rejects implicit pattern and < 8 bits.
        assert!(
            validate_binary_calendar_framing(&BinaryCalendarFramingInput {
                cal_rep: BinaryCalendarRep::Packed,
                eff_len_kind: LengthKind::Explicit,
                explicit_len_opt: Some(4),
                ..base
            })
            .is_err()
        );
    }
}
