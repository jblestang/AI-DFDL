//! Text parsing and character decoding logic for the DFDL parser engine.
//!
//! Normative reference: [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165).

mod delim_scan;
mod escape;
mod parse_scalar;
mod read_payload;
mod zoned;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::schema::ir::ResolvedProperties;

use super::ParserEngine;

/// Selects the effective text pad character property for `simple_type` (DFDL §13.2).
#[inline]
pub(super) fn pad_char_for_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> &str {
    if simple_type.is_numeric() {
        props
            .text_number_pad_character()
            .unwrap_or(&props.text_pad_char)
    } else if matches!(
        simple_type,
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
    ) {
        props
            .text_calendar_pad_character()
            .unwrap_or(&props.text_pad_char)
    } else if simple_type == DfdlSimpleType::Boolean {
        props
            .text_boolean_pad_character()
            .unwrap_or(&props.text_pad_char)
    } else {
        &props.text_pad_char
    }
}

impl<'a> ParserEngine<'a> {
    #[cfg(test)]
    pub(crate) fn parse_text_value(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let plan = crate::schema::semantic::PhysicalCodecPlan::from_text_simple_type(
            simple_type,
            props,
        );
        self.parse_text_value_with_plan(&plan, simple_type, props, dynamic_len, builder, elem_name)
    }

    /// Parses a text scalar value using the precomputed [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan).
    pub(crate) fn parse_text_value_with_plan(
        &mut self,
        plan: &crate::schema::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let (raw_val_string, bytes, already_trimmed): (String, Vec<u8>, bool) =
            self.read_text_payload(simple_type, props, dynamic_len, builder, elem_name)?;
        self.decode_text_scalar_value_with_plan(
            plan,
            simple_type,
            props,
            parse_scalar::TextScalarPayload {
                raw_val_string,
                bytes,
                already_trimmed,
            },
            builder,
            elem_name,
        )
    }
}
