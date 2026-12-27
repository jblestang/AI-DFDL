//! Direction-agnostic binary calendar framing and length constraints shared by parser and unparser.
//!
//! # Normative References
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 formats)

/// Re-exported from `dfdl-sir::semantic::static_rules` (`P5`).
pub use dfdl_sir::semantic::static_rules::{
    validate_binary_calendar_framing, BinaryCalendarFramingInput,
};

#[cfg(test)]
use dfdl_core::error::DFDLErrorKind;
#[cfg(test)]
use dfdl_core::infoset::DfdlSimpleType;
#[cfg(test)]
use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits};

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
